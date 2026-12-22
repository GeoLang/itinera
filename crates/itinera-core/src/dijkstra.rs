use itinera_graph::{Graph, RoadPoint, SpeedProfile};

use crate::astar::astar_search;
use crate::error::RoutingError;
use crate::route::Route;

/// Dijkstra's shortest path algorithm.
///
/// Returns a `Route` from `source` to `target` using the given speed profile
/// to compute edge weights (travel time).
pub fn dijkstra(
    graph: &Graph,
    source: impl Into<RoadPoint>,
    target: impl Into<RoadPoint>,
    profile: &SpeedProfile,
) -> Result<Route, RoutingError> {
    astar_search(graph, &source.into(), &target.into(), profile, |_, _| 0.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use itinera_graph::{Coord, DrivingConditions, Edge, Node, NodeId, TravelModes};

    fn test_graph() -> Graph {
        // Simple 4-node graph:
        // 0 --10s--> 1 --10s--> 3
        //  \                    /
        //   ---25s--> 2 --5s--/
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
                driving_conditions: DrivingConditions::default(),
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
                driving_conditions: DrivingConditions::default(),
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
                driving_conditions: DrivingConditions::default(),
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
                driving_conditions: DrivingConditions::default(),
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
    fn test_dijkstra_shortest_path() {
        let g = test_graph();
        let profile = SpeedProfile::car();
        let route = dijkstra(&g, NodeId(0), NodeId(3), &profile).unwrap();
        // Shortest: 0 -> 1 -> 3 with total weight via profile
        // Edge weights: 500m at 50km/h = 36s each
        // vs 0->2->3: 1250*3.6/50 + 250*3.6/50 = 90+18 = 108s
        // 0->1->3: 36+36 = 72s
        assert_eq!(route.node_ids, vec![0, 1, 3]);
    }

    #[test]
    fn test_dijkstra_no_route() {
        let g = test_graph();
        let profile = SpeedProfile::car();
        // Node 3 has no outgoing edges, so 3->0 should fail
        let result = dijkstra(&g, NodeId(3), NodeId(0), &profile);
        assert!(result.is_err());
    }

    #[test]
    fn test_dijkstra_same_node() {
        let g = test_graph();
        let profile = SpeedProfile::car();
        let route = dijkstra(&g, NodeId(0), NodeId(0), &profile).unwrap();
        assert_eq!(route.distance_m, 0.0);
        assert_eq!(route.node_ids, vec![0]);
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
                driving_conditions: DrivingConditions::default(),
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
                driving_conditions: DrivingConditions::default(),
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
                driving_conditions: DrivingConditions::default(),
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
                driving_conditions: DrivingConditions::default(),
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
    fn test_dijkstra_avoids_banned_left_turn() {
        let g = banned_left_graph();
        let profile = SpeedProfile::car();
        let route = dijkstra(&g, NodeId(0), NodeId(2), &profile).unwrap();
        assert_eq!(route.node_ids, vec![0, 3, 2]);
        assert!(
            !route
                .node_ids
                .windows(2)
                .any(|hop| hop == [1, 2] || hop == [0, 1])
        );
        assert!((route.distance_m - 1600.0).abs() < 1e-6);
    }

    #[test]
    fn test_dijkstra_only_restriction_bans_other_turns() {
        let mut g = banned_left_graph();
        g.restrictions.clear();
        g.add_restriction(itinera_graph::TurnRestriction {
            via_node: NodeId(1),
            from_way: 1,
            to_way: 99,
            restriction_type: itinera_graph::turn::RestrictionType::Only,
            is_straight_on: false,
            applies_to: TravelModes::ALL,
        });
        let profile = SpeedProfile::car();
        let route = dijkstra(&g, NodeId(0), NodeId(2), &profile).unwrap();
        assert_eq!(route.node_ids, vec![0, 3, 2]);
        assert!(!route.node_ids.windows(2).any(|hop| hop == [1, 2]));
    }
}
