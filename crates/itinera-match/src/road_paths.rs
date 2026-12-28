use std::cmp::Ordering;
use std::collections::BinaryHeap;

use itinera_graph::{DirectedWay, Edge, Graph, NodeId, RoadPoint, SpeedProfile};
use rustc_hash::FxHashMap;

type Visit = (NodeId, DirectedWay);

#[derive(Clone, Copy)]
enum ArrivedOver {
    Nothing,
    Start(usize),
    Edge { from: Visit, edge_index: usize },
}

struct Arrival {
    seconds: f64,
    distance_m: f64,
    over: ArrivedOver,
}

struct Goal {
    target_index: usize,
    way: DirectedWay,
    seconds: f64,
    edge: Option<Edge>,
}

enum Ending {
    SameRoad(Edge),
    Junction {
        visit: Visit,
        last_edge: Option<Edge>,
    },
}

struct Found {
    seconds: f64,
    distance_m: f64,
    ending: Ending,
}

struct QueuedVisit {
    seconds: f64,
    visit: Visit,
}

impl PartialEq for QueuedVisit {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}

impl Eq for QueuedVisit {}

impl PartialOrd for QueuedVisit {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for QueuedVisit {
    fn cmp(&self, other: &Self) -> Ordering {
        other.seconds.total_cmp(&self.seconds)
    }
}

pub(crate) struct RoadPaths<'graph> {
    graph: &'graph Graph,
    starts: Vec<Edge>,
    arrivals: FxHashMap<Visit, Arrival>,
    found: Vec<Option<Found>>,
}

impl<'graph> RoadPaths<'graph> {
    pub fn fastest_within(
        graph: &'graph Graph,
        profile: &SpeedProfile,
        source: &RoadPoint,
        targets: &[&RoadPoint],
        longest_path_m: f64,
    ) -> Self {
        let mut paths = Self {
            graph,
            starts: source.departing_edges(),
            arrivals: FxHashMap::default(),
            found: targets
                .iter()
                .map(|target| along_one_road(graph, profile, source, target))
                .collect(),
        };
        paths.search(
            profile,
            source,
            &goals_of(graph, profile, targets),
            longest_path_m,
        );
        paths
    }

    fn search(
        &mut self,
        profile: &SpeedProfile,
        source: &RoadPoint,
        goals: &FxHashMap<NodeId, Vec<Goal>>,
        longest_path_m: f64,
    ) {
        let graph = self.graph;
        let mut queue = BinaryHeap::new();
        if let RoadPoint::Junction(node) = source {
            let arrival = Arrival {
                seconds: 0.0,
                distance_m: 0.0,
                over: ArrivedOver::Nothing,
            };
            self.arrive((*node, DirectedWay::NONE), arrival, &mut queue);
        }
        for start_index in 0..self.starts.len() {
            let edge = &self.starts[start_index];
            let way = graph.way_if_turns_are_restricted(edge.to, edge.directed_way());
            let arrival = Arrival {
                seconds: graph.edge_weight(edge, profile),
                distance_m: edge.distance_m,
                over: ArrivedOver::Start(start_index),
            };
            self.arrive((edge.to, way), arrival, &mut queue);
        }

        while let Some(QueuedVisit { seconds, visit }) = queue.pop() {
            let (node, incoming_way) = visit;
            let arrival = &self.arrivals[&visit];
            if arrival.seconds < seconds {
                continue;
            }
            let distance_m = arrival.distance_m;
            if self
                .slowest_when_all_are_found()
                .is_some_and(|slowest| seconds >= slowest)
            {
                break;
            }
            for goal in goals.get(&node).into_iter().flatten() {
                let path_m = distance_m + goal.edge.as_ref().map_or(0.0, |edge| edge.distance_m);
                let arrival_s = seconds + goal.seconds;
                let is_faster = self.found[goal.target_index]
                    .as_ref()
                    .is_none_or(|found| arrival_s < found.seconds);
                if is_faster
                    && path_m <= longest_path_m
                    && !graph.turn_is_banned(node, incoming_way, goal.way, profile.mode)
                {
                    self.found[goal.target_index] = Some(Found {
                        seconds: arrival_s,
                        distance_m: path_m,
                        ending: Ending::Junction {
                            visit,
                            last_edge: goal.edge.clone(),
                        },
                    });
                }
            }
            let first_edge_index = graph.offsets[node.0 as usize] as usize;
            for (edge, edge_index) in graph.outgoing_edges(node).iter().zip(first_edge_index..) {
                let edge_s = graph.edge_weight(edge, profile);
                let path_m = distance_m + edge.distance_m;
                if edge_s == f64::INFINITY
                    || path_m > longest_path_m
                    || graph.turn_is_banned(node, incoming_way, edge.directed_way(), profile.mode)
                {
                    continue;
                }
                let way = graph.way_if_turns_are_restricted(edge.to, edge.directed_way());
                let arrival = Arrival {
                    seconds: seconds + edge_s,
                    distance_m: path_m,
                    over: ArrivedOver::Edge {
                        from: visit,
                        edge_index,
                    },
                };
                self.arrive((edge.to, way), arrival, &mut queue);
            }
        }
    }

    fn arrive(&mut self, visit: Visit, arrival: Arrival, queue: &mut BinaryHeap<QueuedVisit>) {
        let is_faster = self
            .arrivals
            .get(&visit)
            .is_none_or(|known| arrival.seconds < known.seconds);
        if is_faster {
            queue.push(QueuedVisit {
                seconds: arrival.seconds,
                visit,
            });
            self.arrivals.insert(visit, arrival);
        }
    }

    fn slowest_when_all_are_found(&self) -> Option<f64> {
        self.found
            .iter()
            .map(|found| found.as_ref().map(|found| found.seconds))
            .try_fold(0.0, |slowest: f64, seconds| Some(slowest.max(seconds?)))
    }

    pub fn distance_m(&self, target_index: usize) -> Option<f64> {
        self.found[target_index]
            .as_ref()
            .map(|found| found.distance_m)
    }

    pub fn edges_to(&self, target_index: usize) -> Vec<Edge> {
        let Some(found) = &self.found[target_index] else {
            return Vec::new();
        };
        let (mut visit, last_edge) = match &found.ending {
            Ending::SameRoad(edge) => return vec![edge.clone()],
            Ending::Junction { visit, last_edge } => (*visit, last_edge),
        };
        let mut edges: Vec<Edge> = last_edge.iter().cloned().collect();
        loop {
            match self.arrivals[&visit].over {
                ArrivedOver::Nothing => break,
                ArrivedOver::Start(start_index) => {
                    edges.push(self.starts[start_index].clone());
                    break;
                }
                ArrivedOver::Edge { from, edge_index } => {
                    edges.push(self.graph.edges[edge_index].clone());
                    visit = from;
                }
            }
        }
        edges.reverse();
        edges
    }
}

fn along_one_road(
    graph: &Graph,
    profile: &SpeedProfile,
    source: &RoadPoint,
    target: &RoadPoint,
) -> Option<Found> {
    let edge = source.direct_edge_to(target)?;
    Some(Found {
        seconds: graph.edge_weight(&edge, profile),
        distance_m: edge.distance_m,
        ending: Ending::SameRoad(edge),
    })
}

fn goals_of(
    graph: &Graph,
    profile: &SpeedProfile,
    targets: &[&RoadPoint],
) -> FxHashMap<NodeId, Vec<Goal>> {
    let mut goals: FxHashMap<NodeId, Vec<Goal>> = FxHashMap::default();
    for (target_index, target) in targets.iter().enumerate() {
        if let RoadPoint::Junction(node) = target {
            goals.entry(*node).or_default().push(Goal {
                target_index,
                way: DirectedWay::NONE,
                seconds: 0.0,
                edge: None,
            });
        }
        for edge in target.arriving_edges() {
            goals.entry(edge.from).or_default().push(Goal {
                target_index,
                way: edge.directed_way(),
                seconds: graph.edge_weight(&edge, profile),
                edge: Some(edge),
            });
        }
    }
    goals
}
