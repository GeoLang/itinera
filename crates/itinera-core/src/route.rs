use serde::{Deserialize, Serialize};

use itinera_graph::{Coord, Edge, Graph, RoadPoint, SpeedProfile};

use crate::maneuver::detect_maneuver;

/// A computed route with geometry and turn-by-turn instructions.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Route {
    /// Total distance in meters.
    pub distance_m: f64,
    /// Total duration in seconds.
    pub duration_s: f64,
    /// Ordered node IDs along the path.
    pub node_ids: Vec<u32>,
    /// Route geometry (all coordinates along the path).
    pub geometry: Vec<Coord>,
    /// Turn-by-turn steps.
    pub steps: Vec<RouteStep>,
}

/// A single step in turn-by-turn navigation.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RouteStep {
    pub location: Coord,
    /// Distance of this step in meters.
    pub distance_m: f64,
    /// Duration of this step in seconds.
    pub duration_s: f64,
    /// Road name (if available).
    pub name: Option<String>,
    /// Maneuver at the start of this step.
    pub maneuver: StepManeuver,
}

/// Maneuver type for navigation.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum StepManeuver {
    Depart,
    Arrive,
    TurnLeft,
    TurnRight,
    TurnSlightLeft,
    TurnSlightRight,
    TurnSharpLeft,
    TurnSharpRight,
    Continue,
    UTurn,
    Roundabout { exit_number: u8 },
    Merge,
    Fork { direction: ForkDirection },
}

/// Direction of a fork.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum ForkDirection {
    Left,
    Right,
}

fn stays_on_the_road(previous: &Edge, next: &Edge, maneuver: &StepManeuver) -> bool {
    match maneuver {
        StepManeuver::Continue => previous.name == next.name,
        StepManeuver::TurnSlightLeft | StepManeuver::TurnSlightRight => {
            previous.name == next.name && (next.name.is_some() || previous.way_id == next.way_id)
        }
        _ => false,
    }
}

pub fn route_from_edges(
    graph: &Graph,
    source: &RoadPoint,
    target: &RoadPoint,
    edges: &[&Edge],
    profile: &SpeedProfile,
    duration_s: f64,
) -> Route {
    let mut node_ids = Vec::new();
    let mut geometry = Vec::new();
    if let RoadPoint::Junction(node) = source {
        node_ids.push(node.0);
        geometry.push(graph.road_point_coord(source));
    }
    let ends_at_a_junction = matches!(target, RoadPoint::Junction(_));
    let mut steps: Vec<RouteStep> = Vec::new();
    let mut total_distance = 0.0;

    for (index, &edge) in edges.iter().enumerate() {
        geometry.extend_from_slice(&edge.geometry);
        let is_last = index + 1 == edges.len();
        if !is_last || ends_at_a_junction {
            node_ids.push(edge.to.0);
            geometry.push(graph.nodes[edge.to.0 as usize].coord);
        }
        total_distance += edge.distance_m;

        let edge_duration_s = graph.edge_weight(edge, profile);
        let (location, maneuver) = if index == 0 {
            (graph.road_point_coord(source), StepManeuver::Depart)
        } else {
            let previous_edge = edges[index - 1];
            let maneuver = detect_maneuver(graph, previous_edge, edge);
            if stays_on_the_road(previous_edge, edge, &maneuver)
                && let Some(step) = steps.last_mut()
            {
                step.distance_m += edge.distance_m;
                step.duration_s += edge_duration_s;
                continue;
            }
            (graph.nodes[edge.from.0 as usize].coord, maneuver)
        };
        steps.push(RouteStep {
            location,
            distance_m: edge.distance_m,
            duration_s: edge_duration_s,
            name: edge.name.clone(),
            maneuver,
        });
    }

    if let Some(last_edge_name) = steps.last().map(|step| step.name.clone()) {
        steps.push(RouteStep {
            location: graph.road_point_coord(target),
            distance_m: 0.0,
            duration_s: 0.0,
            name: last_edge_name,
            maneuver: StepManeuver::Arrive,
        });
    }

    Route {
        distance_m: total_distance,
        duration_s,
        node_ids,
        geometry,
        steps,
    }
}
