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
mod route;
mod search_end;
pub mod vrp;

pub use astar::astar;
pub use ch::ContractionHierarchy;
pub use dijkstra::dijkstra;
pub use error::RoutingError;
pub use isochrone::{DEFAULT_CONCAVITY, isochrone};
pub use maneuver::detect_maneuver;
pub use route::{Route, RouteStep, StepManeuver, route_from_edges};
