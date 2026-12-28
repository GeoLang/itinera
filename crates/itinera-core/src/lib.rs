//! # itinera-core
//!
//! Core routing algorithms: Dijkstra, A*, contraction hierarchies, isochrones.

mod astar;
mod busiest_roads;
mod ch;
mod dijkstra;
mod error;
mod isochrone;
mod maneuver;
pub mod network_analysis;
mod reached_areas;
mod route;
mod search_end;
mod separate_parts;
mod stop_order;
#[cfg(test)]
mod test_roads;
mod travel_time_targets;
mod two_way_network;

pub use astar::astar;
pub use busiest_roads::{BusiestRoads, BusyRoad, busiest_roads};
pub use ch::ContractionHierarchy;
pub use dijkstra::dijkstra;
pub use error::RoutingError;
pub use isochrone::{DEFAULT_CONCAVITY, isochrone};
pub use maneuver::detect_maneuver;
pub use reached_areas::{ReachedAreas, Ring, TimedStart, reached_areas};
pub use route::{Route, RouteStep, StepManeuver, route_from_edges};
pub use separate_parts::{SeparatePart, separate_parts};
pub use stop_order::{OrderedTrip, fastest_stop_order};
pub use travel_time_targets::TravelTimeTargets;
pub use two_way_network::edges_of_the_largest_two_way_network;
