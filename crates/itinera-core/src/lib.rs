//! # itinera-core
//!
//! Core routing algorithms: Dijkstra, A*, contraction hierarchies, isochrones.

mod astar;
mod ch;
mod dijkstra;
mod error;
mod isochrone;
mod maneuver;
pub mod network_analysis;
mod reached_areas;
mod route;
mod search_end;
mod travel_time_targets;
pub mod vrp;

pub use astar::astar;
pub use ch::ContractionHierarchy;
pub use dijkstra::dijkstra;
pub use error::RoutingError;
pub use isochrone::{DEFAULT_CONCAVITY, isochrone};
pub use maneuver::detect_maneuver;
pub use reached_areas::{ReachedAreas, Ring, TimedStart, reached_areas};
pub use route::{Route, RouteStep, StepManeuver, route_from_edges};
pub use travel_time_targets::TravelTimeTargets;
