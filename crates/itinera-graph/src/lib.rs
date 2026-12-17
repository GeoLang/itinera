//! # itinera-graph
//!
//! Compact, cache-friendly graph data structure for road networks.
//! Uses a compressed sparse row (CSR) representation for fast traversal.

mod bbox;
mod coord;
mod edge;
mod graph;
mod node;
mod profile;
mod saved_file;
pub mod turn;

pub use bbox::BoundingBox;
pub use coord::{Coord, EARTH_RADIUS_M};
pub use edge::{Edge, ROAD_CLASS_NAMES, road_class_name};
pub use graph::Graph;
pub use node::{Node, NodeId};
pub use profile::{SpeedProfile, TravelMode, TravelModes};
pub use saved_file::{SavedFile, SavedFileError};
pub use turn::{DirectedWay, TurnCost, TurnRestriction};
