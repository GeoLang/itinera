//! # itinera-osm
//!
//! OpenStreetMap data import for road network extraction.
//! Supports XML (.osm) and PBF (.osm.pbf) parsing.

mod error;
pub mod parser;
mod pbf;
mod tags;

pub use error::OsmError;
pub use parser::{ImportStats, OsmImporter};
pub use pbf::parse_pbf;
pub use tags::{
    WayDirection, highway_to_road_class, max_speed_from_tags, modes_allowed_on_way,
    modes_bound_by_turn_restriction, way_direction,
};
