//! Network analysis tools beyond basic routing.
//!
//! Provides graph-level analytics like:
//! - Origin-Destination (OD) cost matrix
//! - Closest facility analysis

use itinera_graph::{Graph, NodeId, RoadPoint, SpeedProfile};

use crate::error::RoutingError;
use crate::travel_time_targets::TravelTimeTargets;

/// A single OD matrix entry.
#[derive(Debug, Clone)]
pub struct OdEntry {
    pub origin_index: usize,
    pub destination_index: usize,
    /// Travel cost (time in seconds or distance in meters depending on profile).
    pub cost: f64,
}

/// Closest facility result.
#[derive(Debug, Clone)]
pub struct ClosestFacility {
    pub demand_index: usize,
    pub facility_index: usize,
    pub cost: f64,
}

/// Compute the Origin-Destination cost matrix for given origin/destination sets.
///
/// Returns travel costs between all origin-destination pairs that are reachable.
pub fn od_matrix(
    graph: &Graph,
    origins: &[RoadPoint],
    destinations: &[RoadPoint],
    profile: &SpeedProfile,
) -> Vec<OdEntry> {
    let targets = TravelTimeTargets::new(graph, destinations.to_vec(), profile);
    let mut results = Vec::new();

    for (origin_index, origin) in origins.iter().enumerate() {
        for (destination_index, cost) in targets.seconds_within(graph, origin, f64::INFINITY) {
            results.push(OdEntry {
                origin_index,
                destination_index,
                cost,
            });
        }
    }

    results
}

/// Find the closest facility for each demand point.
///
/// For each demand point, finds the nearest facility (by travel cost).
pub fn closest_facility(
    graph: &Graph,
    demand_points: &[RoadPoint],
    facilities: &[RoadPoint],
    profile: &SpeedProfile,
) -> Vec<ClosestFacility> {
    let targets = TravelTimeTargets::new(graph, facilities.to_vec(), profile);
    let mut results = Vec::with_capacity(demand_points.len());

    for (demand_index, demand_point) in demand_points.iter().enumerate() {
        let closest = targets
            .seconds_within(graph, demand_point, f64::INFINITY)
            .into_iter()
            .min_by(|(_, left), (_, right)| left.total_cmp(right));

        if let Some((facility_index, cost)) = closest {
            results.push(ClosestFacility {
                demand_index,
                facility_index,
                cost,
            });
        }
    }

    results
}

/// Validate that a node exists in the graph.
pub fn validate_node(graph: &Graph, node: NodeId) -> Result<(), RoutingError> {
    if (node.0 as usize) >= graph.num_nodes() {
        return Err(RoutingError::NodeNotFound(node.0));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use itinera_graph::{
        Coord, DrivingConditions, Edge, Graph, Node, NodeId, SpeedProfile, TravelModes,
    };

    fn test_graph() -> Graph {
        // Simple diamond graph:
        //   0 -> 1 -> 3
        //   0 -> 2 -> 3
        let nodes = vec![
            Node {
                id: NodeId(0),
                coord: Coord { lat: 0.0, lon: 0.0 },
                osm_id: 100,
            },
            Node {
                id: NodeId(1),
                coord: Coord { lat: 1.0, lon: 0.0 },
                osm_id: 101,
            },
            Node {
                id: NodeId(2),
                coord: Coord { lat: 0.0, lon: 1.0 },
                osm_id: 102,
            },
            Node {
                id: NodeId(3),
                coord: Coord { lat: 1.0, lon: 1.0 },
                osm_id: 103,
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
                oneway: false,
                runs_against_way: false,
                open_to: TravelModes::ALL,
                name: Some("Road A".into()),
                geometry: vec![],
            },
            Edge {
                from: NodeId(1),
                to: NodeId(0),
                distance_m: 100.0,
                duration_s: 10.0,
                way_id: 1,
                road_class: 5,
                driving_conditions: DrivingConditions::default(),
                oneway: false,
                runs_against_way: false,
                open_to: TravelModes::ALL,
                name: Some("Road A".into()),
                geometry: vec![],
            },
            Edge {
                from: NodeId(0),
                to: NodeId(2),
                distance_m: 150.0,
                duration_s: 15.0,
                way_id: 2,
                road_class: 5,
                driving_conditions: DrivingConditions::default(),
                oneway: false,
                runs_against_way: false,
                open_to: TravelModes::ALL,
                name: Some("Road B".into()),
                geometry: vec![],
            },
            Edge {
                from: NodeId(2),
                to: NodeId(0),
                distance_m: 150.0,
                duration_s: 15.0,
                way_id: 2,
                road_class: 5,
                driving_conditions: DrivingConditions::default(),
                oneway: false,
                runs_against_way: false,
                open_to: TravelModes::ALL,
                name: Some("Road B".into()),
                geometry: vec![],
            },
            Edge {
                from: NodeId(1),
                to: NodeId(3),
                distance_m: 100.0,
                duration_s: 10.0,
                way_id: 3,
                road_class: 5,
                driving_conditions: DrivingConditions::default(),
                oneway: false,
                runs_against_way: false,
                open_to: TravelModes::ALL,
                name: Some("Road C".into()),
                geometry: vec![],
            },
            Edge {
                from: NodeId(3),
                to: NodeId(1),
                distance_m: 100.0,
                duration_s: 10.0,
                way_id: 3,
                road_class: 5,
                driving_conditions: DrivingConditions::default(),
                oneway: false,
                runs_against_way: false,
                open_to: TravelModes::ALL,
                name: Some("Road C".into()),
                geometry: vec![],
            },
            Edge {
                from: NodeId(2),
                to: NodeId(3),
                distance_m: 100.0,
                duration_s: 10.0,
                way_id: 4,
                road_class: 5,
                driving_conditions: DrivingConditions::default(),
                oneway: false,
                runs_against_way: false,
                open_to: TravelModes::ALL,
                name: Some("Road D".into()),
                geometry: vec![],
            },
            Edge {
                from: NodeId(3),
                to: NodeId(2),
                distance_m: 100.0,
                duration_s: 10.0,
                way_id: 4,
                road_class: 5,
                driving_conditions: DrivingConditions::default(),
                oneway: false,
                runs_against_way: false,
                open_to: TravelModes::ALL,
                name: Some("Road D".into()),
                geometry: vec![],
            },
        ];
        Graph::build(nodes, edges)
    }

    fn profile() -> SpeedProfile {
        SpeedProfile::car()
    }

    #[test]
    fn test_od_matrix() {
        let graph = test_graph();
        let p = profile();
        let origins = [NodeId(0).into()];
        let destinations = [NodeId(1).into(), NodeId(3).into()];

        let matrix = od_matrix(&graph, &origins, &destinations, &p);
        assert!(!matrix.is_empty());

        // Should find route from 0 to 1 (direct) and 0 to 3 (via 1 or 2)
        let to_1 = matrix.iter().find(|e| e.destination_index == 0);
        assert!(to_1.is_some());
        assert!(to_1.unwrap().cost > 0.0);

        let to_3 = matrix.iter().find(|e| e.destination_index == 1);
        assert!(to_3.is_some());
    }

    #[test]
    fn test_closest_facility() {
        let graph = test_graph();
        let p = profile();
        let demand = [NodeId(0).into()];
        let facilities = [NodeId(1).into(), NodeId(3).into()];

        let results = closest_facility(&graph, &demand, &facilities, &p);
        assert_eq!(results.len(), 1);
        // Node 1 is closer to node 0 than node 3
        assert_eq!(results[0].facility_index, 0);
    }

    #[test]
    fn test_validate_node_valid() {
        let graph = test_graph();
        assert!(validate_node(&graph, NodeId(0)).is_ok());
        assert!(validate_node(&graph, NodeId(3)).is_ok());
    }

    #[test]
    fn test_validate_node_invalid() {
        let graph = test_graph();
        assert!(validate_node(&graph, NodeId(99)).is_err());
    }
}
