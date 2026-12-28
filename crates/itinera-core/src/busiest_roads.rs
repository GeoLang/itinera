use std::cmp::Ordering;
use std::collections::BinaryHeap;

use itinera_graph::{Graph, NodeId, SpeedProfile};

const SAME_TIME_S: f64 = 1e-9;
const NOT_REACHED: u32 = u32::MAX;

struct QueuedJunction {
    seconds: f64,
    node: usize,
}

impl PartialEq for QueuedJunction {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}

impl Eq for QueuedJunction {}

impl PartialOrd for QueuedJunction {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for QueuedJunction {
    fn cmp(&self, other: &Self) -> Ordering {
        other.seconds.total_cmp(&self.seconds)
    }
}

pub struct BusyRoad {
    pub edge_index: usize,
    pub share_of_trips: f64,
}

pub struct BusiestRoads {
    pub roads: Vec<BusyRoad>,
    pub sampled_starts: usize,
    pub junctions: usize,
}

#[derive(Clone, Copy)]
struct OpenEdge {
    other_end: u32,
    edge_index: u32,
    seconds: f64,
}

struct EdgesByJunction {
    offsets: Vec<u32>,
    edges: Vec<OpenEdge>,
}

impl EdgesByJunction {
    fn at(&self, node: usize) -> &[OpenEdge] {
        &self.edges[self.offsets[node] as usize..self.offsets[node + 1] as usize]
    }
}

struct OpenNetwork {
    leaving: EdgesByJunction,
    entering: EdgesByJunction,
}

impl OpenNetwork {
    fn new(graph: &Graph, profile: &SpeedProfile) -> Self {
        let by_junction = |edges_at: &dyn Fn(usize) -> Vec<(u32, NodeId)>| {
            let mut offsets = vec![0];
            let mut edges = Vec::new();
            for node in 0..graph.num_nodes() {
                edges.extend(edges_at(node).into_iter().filter_map(
                    |(edge_index, NodeId(other_end))| {
                        let seconds = graph.edge_weight(&graph.edges[edge_index as usize], profile);
                        seconds.is_finite().then_some(OpenEdge {
                            other_end,
                            edge_index,
                            seconds,
                        })
                    },
                ));
                offsets.push(edges.len() as u32);
            }
            EdgesByJunction { offsets, edges }
        };
        Self {
            leaving: by_junction(&|node| {
                (graph.offsets[node]..graph.offsets[node + 1])
                    .map(|edge| (edge, graph.edges[edge as usize].to))
                    .collect()
            }),
            entering: by_junction(&|node| {
                graph.rev_edge_indices
                    [graph.rev_offsets[node] as usize..graph.rev_offsets[node + 1] as usize]
                    .iter()
                    .map(|&edge| (edge, graph.edges[edge as usize].from))
                    .collect()
            }),
        }
    }
}

#[must_use]
pub fn busiest_roads(graph: &Graph, profile: &SpeedProfile, max_starts: usize) -> BusiestRoads {
    let network = OpenNetwork::new(graph, profile);
    let junctions: Vec<usize> = (0..graph.num_nodes())
        .filter(|&node| !network.leaving.at(node).is_empty())
        .collect();
    let sampled_starts = max_starts.min(junctions.len());
    // evenly spaced, so the same network gives the same answer again
    let starts =
        (0..sampled_starts).map(|index| junctions[index * junctions.len() / sampled_starts]);

    let mut trips_over = vec![0.0; graph.num_edges()];
    let mut trip_count = 0;
    for start in starts {
        trip_count += add_trips_from(&network, start, &mut trips_over);
    }

    let mut roads: Vec<BusyRoad> = graph
        .open_roads(profile)
        .into_iter()
        .map(|road| {
            let trips = trips_over[road.edge_index]
                + road.other_direction.map_or(0.0, |other| trips_over[other]);
            BusyRoad {
                edge_index: road.edge_index,
                share_of_trips: trips / trip_count.max(1) as f64,
            }
        })
        .collect();
    roads.sort_by(|left, right| right.share_of_trips.total_cmp(&left.share_of_trips));
    BusiestRoads {
        roads,
        sampled_starts,
        junctions: junctions.len(),
    }
}

fn add_trips_from(network: &OpenNetwork, start: usize, trips_over: &mut [f64]) -> usize {
    // Brandes 2001, for edges
    let junction_count = network.leaving.offsets.len() - 1;
    let mut seconds = vec![f64::INFINITY; junction_count];
    let mut path_count = vec![0.0; junction_count];
    let mut place_in_order = vec![NOT_REACHED; junction_count];
    let mut order: Vec<usize> = Vec::new();
    let mut queue = BinaryHeap::new();
    seconds[start] = 0.0;
    path_count[start] = 1.0;
    queue.push(QueuedJunction {
        seconds: 0.0,
        node: start,
    });

    let is_on_fastest_path =
        |edge: &OpenEdge, node: usize, seconds: &[f64], place_in_order: &[u32]| {
            let from = edge.other_end as usize;
            place_in_order[from] < place_in_order[node]
                && (seconds[from] + edge.seconds - seconds[node]).abs() < SAME_TIME_S
        };

    while let Some(QueuedJunction { node, .. }) = queue.pop() {
        if place_in_order[node] != NOT_REACHED {
            continue;
        }
        place_in_order[node] = order.len() as u32;
        order.push(node);
        for edge in network.entering.at(node) {
            if is_on_fastest_path(edge, node, &seconds, &place_in_order) {
                path_count[node] += path_count[edge.other_end as usize];
            }
        }
        for edge in network.leaving.at(node) {
            let next = edge.other_end as usize;
            let arrival_s = seconds[node] + edge.seconds;
            if arrival_s < seconds[next] {
                seconds[next] = arrival_s;
                queue.push(QueuedJunction {
                    seconds: arrival_s,
                    node: next,
                });
            }
        }
    }

    let mut trips_through = vec![0.0; junction_count];
    for &node in order[1..].iter().rev() {
        let trips_per_path = (1.0 + trips_through[node]) / path_count[node];
        for edge in network.entering.at(node) {
            if is_on_fastest_path(edge, node, &seconds, &place_in_order) {
                let from = edge.other_end as usize;
                let trips = path_count[from] * trips_per_path;
                trips_over[edge.edge_index as usize] += trips;
                trips_through[from] += trips;
            }
        }
    }
    order.len() - 1
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_roads::{TestRoad, graph_of};

    fn trips(graph: &Graph, max_starts: usize) -> Vec<((u32, u32), f64)> {
        busiest_roads(graph, &SpeedProfile::car(), max_starts)
            .roads
            .into_iter()
            .map(|road| {
                let edge = &graph.edges[road.edge_index];
                ((edge.from.0, edge.to.0), road.share_of_trips)
            })
            .collect()
    }

    #[test]
    fn the_middle_road_of_three_has_two_thirds_of_the_trips() {
        let graph = graph_of(&[
            TestRoad::new(0, 1, 1000.0),
            TestRoad::new(1, 2, 1000.0),
            TestRoad::new(2, 3, 1000.0),
        ]);

        // 12 trips between 4 junctions: 0-1 has 6 of them, 1-2 has 8, 2-3 has 6
        let shares = trips(&graph, 100);
        assert_eq!(shares[0].0, (1, 2));
        assert!((shares[0].1 - 8.0 / 12.0).abs() < 1e-12);
        assert!((shares[1].1 - 0.5).abs() < 1e-12);
        assert!((shares[2].1 - 0.5).abs() < 1e-12);
    }

    #[test]
    fn trips_with_two_equally_fast_ways_count_half_on_each() {
        let graph = graph_of(&[
            TestRoad::one_way(0, 1, 1000.0),
            TestRoad::one_way(0, 2, 1000.0),
            TestRoad::one_way(1, 3, 1000.0),
            TestRoad::one_way(2, 3, 1000.0),
        ]);

        // trips 0-1, 0-2, 0-3, 1-3 and 2-3, and each road has one of its own and half of 0-3
        for (road, share) in trips(&graph, 100) {
            assert!((share - 1.5 / 5.0).abs() < 1e-12, "{road:?} {share}");
        }
    }

    #[test]
    fn roads_closed_to_the_mode_have_no_trips_and_are_no_starts() {
        let mut roads = vec![TestRoad::new(0, 1, 1000.0), TestRoad::new(1, 2, 1000.0)];
        roads.extend((3..20).map(|node| TestRoad {
            road_class: TestRoad::FOOTWAY,
            ..TestRoad::new(node, node + 1, 1000.0)
        }));
        let graph = graph_of(&roads);

        let result = busiest_roads(&graph, &SpeedProfile::car(), 3);

        assert_eq!((result.junctions, result.sampled_starts), (3, 3));
        assert_eq!(result.roads.len(), 2);
        assert!((result.roads[0].share_of_trips - 4.0 / 6.0).abs() < 1e-12);
    }
}
