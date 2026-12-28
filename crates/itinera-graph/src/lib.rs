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
mod road_point;
mod saved_file;
pub mod turn;

pub use bbox::BoundingBox;
pub use coord::{Coord, EARTH_RADIUS_M, SegmentPoint};
pub use edge::{DrivingConditions, Edge, ROAD_CLASS_NAMES, SERVICE_CLASS, road_class_name};
pub use graph::{Graph, OpenRoad};
pub use node::{Node, NodeId};
pub use profile::{MotorTiming, SpeedProfile, TravelMode, TravelModes};
pub use road_point::{EdgePosition, RoadPoint};
pub use saved_file::{SavedFile, SavedFileError};
pub use turn::{DirectedWay, TurnRestriction};
