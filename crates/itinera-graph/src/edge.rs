use serde::{Deserialize, Serialize};

use crate::{DirectedWay, NodeId, TravelModes};

/// Names for `Edge::road_class`, index 0 being the class the OSM import gives a
/// way it does not recognise.
pub const ROAD_CLASS_NAMES: [&str; 8] = [
    "unknown",
    "motorway",
    "trunk",
    "primary",
    "secondary",
    "tertiary",
    "unclassified",
    "residential",
];

/// Name of an `Edge::road_class`. Values outside the table read as unknown.
#[must_use]
pub fn road_class_name(road_class: u8) -> &'static str {
    ROAD_CLASS_NAMES
        .get(road_class as usize)
        .copied()
        .unwrap_or(ROAD_CLASS_NAMES[0])
}

/// A directed edge in the road network graph.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Edge {
    /// Source node.
    pub from: NodeId,
    /// Target node.
    pub to: NodeId,
    /// Length in meters.
    pub distance_m: f64,
    /// Travel time in seconds at free-flow speed.
    pub duration_s: f64,
    /// OSM way ID (for debugging / turn-by-turn).
    pub way_id: i64,
    /// Road class (motorway=1 .. residential=7).
    pub road_class: u8,
    /// Whether this is a one-way edge.
    pub oneway: bool,
    pub runs_against_way: bool,
    pub open_to: TravelModes,
    /// Optional road name.
    pub name: Option<String>,
    /// Edge geometry (sequence of intermediate coordinates, excluding endpoints).
    pub geometry: Vec<crate::Coord>,
}

impl Edge {
    #[must_use]
    pub fn directed_way(&self) -> DirectedWay {
        DirectedWay::new(self.way_id, self.runs_against_way)
    }
}
