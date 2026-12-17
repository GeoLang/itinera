use std::cmp::Ordering;
use std::collections::{BinaryHeap, HashMap, HashSet};
use std::ops::ControlFlow;

use itinera_graph::{Coord, DirectedWay, Edge, Graph, NodeId, SpeedProfile};

use crate::error::RoutingError;
use crate::route::{Route, route_from_edges};

/// State with f-score for A*.
#[derive(Debug, Clone)]
struct AStarState {
    f_score: f64,
    g_score: f64,
    node: NodeId,
    incoming_way: DirectedWay,
}

impl PartialEq for AStarState {
    fn eq(&self, other: &Self) -> bool {
        self.f_score == other.f_score
    }
}

impl Eq for AStarState {}

impl PartialOrd for AStarState {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for AStarState {
    fn cmp(&self, other: &Self) -> Ordering {
        other
            .f_score
            .partial_cmp(&self.f_score)
            .unwrap_or(Ordering::Equal)
    }
}

/// Heuristic: estimated travel time from coord to target using haversine distance
/// at a generous max speed (150 km/h) to ensure admissibility.
fn travel_time_heuristic(from: Coord, to: Coord) -> f64 {
    let dist = from.distance_to(to);
    // time = distance / speed; 150 km/h = 41.67 m/s
    dist / 41.67
}

type NodeAndIncomingWay = (u32, DirectedWay);
type PreviousEdges<'graph> = HashMap<NodeAndIncomingWay, (NodeAndIncomingWay, &'graph Edge)>;

fn search<'graph>(
    graph: &'graph Graph,
    source: NodeId,
    profile: &SpeedProfile,
    heuristic: impl Fn(NodeId) -> f64,
    mut on_settled: impl FnMut(NodeId, DirectedWay, f64) -> ControlFlow<()>,
) -> PreviousEdges<'graph> {
    let mut g_scores: HashMap<NodeAndIncomingWay, f64> = HashMap::new();
    let mut prev = PreviousEdges::new();
    let mut settled: HashSet<NodeAndIncomingWay> = HashSet::new();

    g_scores.insert((source.0, DirectedWay::NONE), 0.0);

    let mut heap = BinaryHeap::new();
    heap.push(AStarState {
        f_score: heuristic(source),
        g_score: 0.0,
        node: source,
        incoming_way: DirectedWay::NONE,
    });

    while let Some(AStarState {
        g_score,
        node,
        incoming_way,
        ..
    }) = heap.pop()
    {
        let key = (node.0, incoming_way);
        if !settled.insert(key) {
            continue;
        }

        if g_score > g_scores.get(&key).copied().unwrap_or(f64::INFINITY) {
            continue;
        }

        if on_settled(node, incoming_way, g_score).is_break() {
            break;
        }

        for edge in graph.outgoing_edges(node) {
            let weight = graph.edge_weight(edge, profile);
            if weight == f64::INFINITY {
                continue;
            }
            if graph.turn_is_banned(node, incoming_way, edge.directed_way(), profile.mode) {
                continue;
            }

            let next_way = graph.way_if_turns_are_restricted(edge.to, edge.directed_way());
            let next_key = (edge.to.0, next_way);
            let new_g = g_score + weight;

            if new_g < g_scores.get(&next_key).copied().unwrap_or(f64::INFINITY) {
                g_scores.insert(next_key, new_g);
                prev.insert(next_key, (key, edge));

                heap.push(AStarState {
                    f_score: new_g + heuristic(edge.to),
                    g_score: new_g,
                    node: edge.to,
                    incoming_way: next_way,
                });
            }
        }
    }

    prev
}

pub(crate) fn astar_search(
    graph: &Graph,
    source: NodeId,
    target: NodeId,
    profile: &SpeedProfile,
    heuristic: fn(Coord, Coord) -> f64,
) -> Result<Route, RoutingError> {
    if graph.num_nodes() == 0 {
        return Err(RoutingError::EmptyGraph);
    }
    if graph.node_coord(source).is_none() {
        return Err(RoutingError::NodeNotFound(source.0));
    }
    let target_coord = graph
        .node_coord(target)
        .ok_or(RoutingError::NodeNotFound(target.0))?;

    let mut arrival: Option<(DirectedWay, f64)> = None;
    let prev = search(
        graph,
        source,
        profile,
        |node| heuristic(graph.nodes[node.0 as usize].coord, target_coord),
        |node, incoming_way, duration_s| {
            if node != target {
                return ControlFlow::Continue(());
            }
            arrival = Some((incoming_way, duration_s));
            ControlFlow::Break(())
        },
    );

    let Some((arrival_way, duration_s)) = arrival else {
        return Err(RoutingError::NoRoute {
            from: format!("{source:?}"),
            to: format!("{target:?}"),
        });
    };

    let mut edges = Vec::new();
    let mut current = (target.0, arrival_way);
    while current.0 != source.0 {
        let (previous, edge) = prev[&current];
        edges.push(edge);
        current = previous;
    }
    edges.reverse();

    Ok(route_from_edges(graph, source, &edges, profile, duration_s))
}

pub(crate) fn travel_times(
    graph: &Graph,
    source: NodeId,
    targets: &[NodeId],
    profile: &SpeedProfile,
) -> Vec<Option<f64>> {
    let mut seconds_to: HashMap<NodeId, f64> = HashMap::new();
    let mut unreached: HashSet<NodeId> = targets.iter().copied().collect();
    search(
        graph,
        source,
        profile,
        |_| 0.0,
        |node, _, duration_s| {
            if unreached.remove(&node) {
                seconds_to.insert(node, duration_s);
            }
            if unreached.is_empty() {
                ControlFlow::Break(())
            } else {
                ControlFlow::Continue(())
            }
        },
    );
    targets
        .iter()
        .map(|target| seconds_to.get(target).copied())
        .collect()
}

/// A* shortest path algorithm with haversine heuristic.
///
/// Typically 2-5x faster than Dijkstra for long-distance routes
/// due to directed search toward the target.
pub fn astar(
    graph: &Graph,
    source: NodeId,
    target: NodeId,
    profile: &SpeedProfile,
) -> Result<Route, RoutingError> {
    astar_search(graph, source, target, profile, travel_time_heuristic)
}

#[cfg(test)]
mod tests {
    use super::*;
    use itinera_graph::{Node, TravelModes};

    fn test_graph() -> Graph {
        let nodes = vec![
            Node {
                id: NodeId(0),
                coord: Coord::new(0.0, 0.0),
                osm_id: 1,
            },
            Node {
                id: NodeId(1),
                coord: Coord::new(0.0, 1.0),
                osm_id: 2,
            },
            Node {
                id: NodeId(2),
                coord: Coord::new(1.0, 0.0),
                osm_id: 3,
            },
            Node {
                id: NodeId(3),
                coord: Coord::new(1.0, 1.0),
                osm_id: 4,
            },
        ];

        let edges = vec![
            Edge {
                from: NodeId(0),
                to: NodeId(1),
                distance_m: 500.0,
                duration_s: 10.0,
                way_id: 1,
                road_class: 5,
                oneway: true,
                runs_against_way: false,
                open_to: TravelModes::ALL,
                name: Some("A".into()),
                geometry: vec![],
            },
            Edge {
                from: NodeId(1),
                to: NodeId(3),
                distance_m: 500.0,
                duration_s: 10.0,
                way_id: 2,
                road_class: 5,
                oneway: true,
                runs_against_way: false,
                open_to: TravelModes::ALL,
                name: Some("B".into()),
                geometry: vec![],
            },
            Edge {
                from: NodeId(0),
                to: NodeId(2),
                distance_m: 1250.0,
                duration_s: 25.0,
                way_id: 3,
                road_class: 5,
                oneway: true,
                runs_against_way: false,
                open_to: TravelModes::ALL,
                name: Some("C".into()),
                geometry: vec![],
            },
            Edge {
                from: NodeId(2),
                to: NodeId(3),
                distance_m: 250.0,
                duration_s: 5.0,
                way_id: 4,
                road_class: 5,
                oneway: true,
                runs_against_way: false,
                open_to: TravelModes::ALL,
                name: Some("D".into()),
                geometry: vec![],
            },
        ];

        Graph::build(nodes, edges)
    }

    #[test]
    fn test_astar_finds_same_path_as_dijkstra() {
        let g = test_graph();
        let profile = SpeedProfile::car();
        let route = astar(&g, NodeId(0), NodeId(3), &profile).unwrap();
        assert_eq!(route.node_ids, vec![0, 1, 3]);
    }

    #[test]
    fn test_astar_no_route() {
        let g = test_graph();
        let profile = SpeedProfile::car();
        let result = astar(&g, NodeId(3), NodeId(0), &profile);
        assert!(result.is_err());
    }

    fn banned_left_graph() -> Graph {
        let nodes = vec![
            Node {
                id: NodeId(0),
                coord: Coord::new(0.0, 0.0),
                osm_id: 1,
            },
            Node {
                id: NodeId(1),
                coord: Coord::new(0.0, 1.0),
                osm_id: 2,
            },
            Node {
                id: NodeId(2),
                coord: Coord::new(0.0, 2.0),
                osm_id: 3,
            },
            Node {
                id: NodeId(3),
                coord: Coord::new(1.0, 1.0),
                osm_id: 4,
            },
        ];
        let edges = vec![
            Edge {
                from: NodeId(0),
                to: NodeId(1),
                distance_m: 100.0,
                duration_s: 10.0,
                way_id: 1,
                road_class: 5,
                oneway: true,
                runs_against_way: false,
                open_to: TravelModes::ALL,
                name: None,
                geometry: vec![],
            },
            Edge {
                from: NodeId(1),
                to: NodeId(2),
                distance_m: 100.0,
                duration_s: 10.0,
                way_id: 2,
                road_class: 5,
                oneway: true,
                runs_against_way: false,
                open_to: TravelModes::ALL,
                name: None,
                geometry: vec![],
            },
            Edge {
                from: NodeId(0),
                to: NodeId(3),
                distance_m: 800.0,
                duration_s: 80.0,
                way_id: 3,
                road_class: 5,
                oneway: true,
                runs_against_way: false,
                open_to: TravelModes::ALL,
                name: None,
                geometry: vec![],
            },
            Edge {
                from: NodeId(3),
                to: NodeId(2),
                distance_m: 800.0,
                duration_s: 80.0,
                way_id: 4,
                road_class: 5,
                oneway: true,
                runs_against_way: false,
                open_to: TravelModes::ALL,
                name: None,
                geometry: vec![],
            },
        ];
        let mut g = Graph::build(nodes, edges);
        g.add_restriction(itinera_graph::TurnRestriction {
            via_node: NodeId(1),
            from_way: 1,
            to_way: 2,
            restriction_type: itinera_graph::turn::RestrictionType::No,
            is_straight_on: false,
            applies_to: TravelModes::ALL,
        });
        g
    }

    #[test]
    fn test_astar_avoids_banned_left_turn() {
        let g = banned_left_graph();
        let profile = SpeedProfile::car();
        let route = astar(&g, NodeId(0), NodeId(2), &profile).unwrap();
        assert_eq!(route.node_ids, vec![0, 3, 2]);
        assert!(!route.node_ids.windows(2).any(|hop| hop == [1, 2]));
        assert!((route.distance_m - 1600.0).abs() < 1e-6);
    }
}
