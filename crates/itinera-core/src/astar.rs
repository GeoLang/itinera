use std::cmp::Ordering;
use std::collections::{BinaryHeap, HashMap, HashSet};

use itinera_graph::{Coord, DirectedWay, Edge, Graph, NodeId, RoadPoint, SpeedProfile};

use crate::error::RoutingError;
use crate::route::{Route, route_from_edges};
use crate::search_end::{SearchEnd, cheapest_partial_edge, search_goals, search_starts};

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
    starts: &[SearchEnd],
    profile: &SpeedProfile,
    heuristic: impl Fn(NodeId) -> f64,
    mut cost_limit_after_settling: impl FnMut(NodeId, DirectedWay, f64) -> f64,
) -> PreviousEdges<'graph> {
    let mut g_scores: HashMap<NodeAndIncomingWay, f64> = HashMap::new();
    let mut prev = PreviousEdges::new();
    let mut settled: HashSet<NodeAndIncomingWay> = HashSet::new();

    let mut heap = BinaryHeap::new();
    for start in starts {
        let g_score = g_scores
            .entry((start.node.0, start.way))
            .or_insert(f64::INFINITY);
        *g_score = g_score.min(start.cost);
        heap.push(AStarState {
            f_score: start.cost + heuristic(start.node),
            g_score: start.cost,
            node: start.node,
            incoming_way: start.way,
        });
    }

    let mut cost_limit = f64::INFINITY;
    while let Some(AStarState {
        f_score,
        g_score,
        node,
        incoming_way,
    }) = heap.pop()
    {
        if f_score >= cost_limit {
            break;
        }

        let key = (node.0, incoming_way);
        if !settled.insert(key) {
            continue;
        }

        if g_score > g_scores.get(&key).copied().unwrap_or(f64::INFINITY) {
            continue;
        }

        cost_limit = cost_limit_after_settling(node, incoming_way, g_score);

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
    source: &RoadPoint,
    target: &RoadPoint,
    profile: &SpeedProfile,
    heuristic: fn(Coord, Coord) -> f64,
) -> Result<Route, RoutingError> {
    if graph.num_nodes() == 0 {
        return Err(RoutingError::EmptyGraph);
    }
    for point in [source, target] {
        if let RoadPoint::Junction(node) = point
            && graph.node_coord(*node).is_none()
        {
            return Err(RoutingError::NodeNotFound(node.0));
        }
    }

    let starts = search_starts(graph, source, profile);
    let goals = search_goals(graph, target, profile);
    let target_coord = graph.road_point_coord(target);
    let direct_edge = source.direct_edge_to(target);
    let mut duration_s = direct_edge
        .as_ref()
        .map_or(f64::INFINITY, |edge| graph.edge_weight(edge, profile));
    let mut arrival: Option<(NodeAndIncomingWay, &SearchEnd)> = None;
    let prev = search(
        graph,
        &starts,
        profile,
        |node| heuristic(graph.nodes[node.0 as usize].coord, target_coord),
        |node, incoming_way, node_duration_s| {
            for goal in goals.iter().filter(|goal| goal.node == node) {
                if graph.turn_is_banned(node, incoming_way, goal.way, profile.mode) {
                    continue;
                }
                let arrival_s = node_duration_s + goal.cost;
                if arrival_s < duration_s {
                    duration_s = arrival_s;
                    arrival = Some(((node.0, incoming_way), goal));
                }
            }
            duration_s
        },
    );

    if duration_s == f64::INFINITY {
        let describe = |point: &RoadPoint| {
            let coord = graph.road_point_coord(point);
            format!("{}, {}", coord.lat, coord.lon)
        };
        return Err(RoutingError::NoRoute {
            from: describe(source),
            to: describe(target),
        });
    }

    let mut edges = Vec::new();
    if let Some((last_junction, goal)) = arrival {
        edges.extend(&goal.partial_edge);
        let mut current = last_junction;
        while let Some(&(previous, edge)) = prev.get(&current) {
            edges.push(edge);
            current = previous;
        }
        edges.extend(cheapest_partial_edge(&starts, NodeId(current.0), current.1));
        edges.reverse();
    } else {
        edges.extend(&direct_edge);
    }

    Ok(route_from_edges(
        graph, source, target, &edges, profile, duration_s,
    ))
}

pub(crate) fn travel_times(
    graph: &Graph,
    source: &RoadPoint,
    targets: &[RoadPoint],
    profile: &SpeedProfile,
) -> Vec<Option<f64>> {
    let mut seconds_to: Vec<f64> = targets
        .iter()
        .map(|target| {
            source
                .direct_edge_to(target)
                .map_or(f64::INFINITY, |edge| graph.edge_weight(&edge, profile))
        })
        .collect();
    let mut goals_at: HashMap<NodeId, Vec<(usize, SearchEnd)>> = HashMap::new();
    for (target_index, target) in targets.iter().enumerate() {
        for goal in search_goals(graph, target, profile) {
            goals_at
                .entry(goal.node)
                .or_default()
                .push((target_index, goal));
        }
    }

    let longest = |seconds_to: &[f64]| seconds_to.iter().copied().fold(0.0, f64::max);
    let mut longest_s = longest(&seconds_to);
    search(
        graph,
        &search_starts(graph, source, profile),
        profile,
        |_| 0.0,
        |node, incoming_way, node_duration_s| {
            for (target_index, goal) in goals_at.get(&node).into_iter().flatten() {
                let arrival_s = node_duration_s + goal.cost;
                if arrival_s < seconds_to[*target_index]
                    && !graph.turn_is_banned(node, incoming_way, goal.way, profile.mode)
                {
                    seconds_to[*target_index] = arrival_s;
                    longest_s = longest(&seconds_to);
                }
            }
            longest_s
        },
    );
    seconds_to
        .into_iter()
        .map(|seconds| (seconds < f64::INFINITY).then_some(seconds))
        .collect()
}

/// A* shortest path algorithm with haversine heuristic.
///
/// Typically 2-5x faster than Dijkstra for long-distance routes
/// due to directed search toward the target.
pub fn astar(
    graph: &Graph,
    source: impl Into<RoadPoint>,
    target: impl Into<RoadPoint>,
    profile: &SpeedProfile,
) -> Result<Route, RoutingError> {
    astar_search(
        graph,
        &source.into(),
        &target.into(),
        profile,
        travel_time_heuristic,
    )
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
