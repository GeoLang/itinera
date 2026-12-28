use std::sync::Arc;

use axum::{
    Router,
    extract::{Query, State},
    http::StatusCode,
    middleware,
    response::Json,
    routing::{get, post},
};
use serde::{Deserialize, Serialize};
use tokio::sync::Semaphore;
use tower_http::cors::CorsLayer;
use tower_http::trace::TraceLayer;

use itinera_core::{
    ContractionHierarchy, DEFAULT_CONCAVITY, Route, RouteStep, astar, dijkstra, fastest_stop_order,
    isochrone, network_analysis,
};
use itinera_graph::{Coord, Graph, RoadPoint, SpeedProfile};

use crate::map_match::match_handler;
use crate::metrics;
use crate::public_roads::{busiest_roads_handler, cut_off_roads_handler, edges_with_a_way_back};
use crate::state::AppState;
use crate::transit::{transit_feeds, transit_isochrone, transit_plan};

/// Build the HTTP router.
pub fn router(state: AppState) -> Router {
    // Install Prometheus metrics
    metrics::install();

    Router::new()
        .route("/route", get(route_handler))
        .route("/nearest", get(nearest_handler))
        .route("/isochrone", get(isochrone_handler))
        .route("/match", post(match_handler))
        .route("/delivery/optimize", post(delivery_optimize))
        .route("/network/busiest-roads", get(busiest_roads_handler))
        .route("/network/cut-off-roads", get(cut_off_roads_handler))
        .route("/network/od-matrix", post(network_od_matrix))
        .route("/network/closest-facility", post(network_closest_facility))
        .route("/transit/feeds", get(transit_feeds))
        .route("/transit/plan", get(transit_plan))
        .route("/transit/isochrone", get(transit_isochrone))
        .route("/health", get(health_handler))
        .route("/healthz", get(liveness_handler))
        .route("/readyz", get(readiness_handler))
        .route("/metrics", get(metrics::metrics_handler))
        .layer(middleware::from_fn_with_state(
            platform_auth::TokenGate::new(signing_secret()),
            platform_auth::auth_middleware,
        ))
        .layer(TraceLayer::new_for_http())
        .layer(CorsLayer::permissive())
        .with_state(state)
}

fn signing_secret() -> Option<String> {
    const VARIABLE: &str = "ITINERA_JWT_SECRET";
    let secret = std::env::var_os(VARIABLE)?
        .into_string()
        .unwrap_or_else(|_| panic!("{VARIABLE} is set but not UTF-8"));
    platform_auth::check_signing_secret(VARIABLE, &secret).unwrap_or_else(|weak| panic!("{weak}"));
    Some(secret)
}

// === Request/Response types ===

#[derive(Debug, Deserialize)]
struct RouteQuery {
    /// Source coordinate: "lat,lon"
    from: String,
    /// Target coordinate: "lat,lon"
    to: String,
    /// Algorithm: "dijkstra", "astar", or "ch" (default: "astar")
    algorithm: Option<String>,
    /// Profile: "car", "bicycle", "pedestrian", "truck" (default: "car")
    profile: Option<String>,
}

#[derive(Debug, Deserialize)]
struct NearestQuery {
    lat: f64,
    lon: f64,
}

#[derive(Debug, Deserialize)]
struct IsochroneQuery {
    lat: f64,
    lon: f64,
    /// Max travel time in seconds.
    max_seconds: f64,
    /// Profile: "car", "bicycle", "pedestrian", "truck" (default: "car")
    profile: Option<String>,
    /// Boundary concavity: lower hugs the network more closely (default: 1.0)
    concavity: Option<f64>,
}

#[derive(Debug, Serialize)]
struct RouteResponse {
    distance_m: f64,
    duration_s: f64,
    from_snap_distance_m: f64,
    to_snap_distance_m: f64,
    geometry: Vec<[f64; 2]>,
    steps: Vec<StepResponse>,
}

#[derive(Debug, Serialize)]
pub(crate) struct StepResponse {
    location: [f64; 2],
    distance_m: f64,
    duration_s: f64,
    name: Option<String>,
    maneuver: String,
}

impl From<&RouteStep> for StepResponse {
    fn from(step: &RouteStep) -> Self {
        Self {
            location: [step.location.lat, step.location.lon],
            distance_m: step.distance_m,
            duration_s: step.duration_s,
            name: step.name.clone(),
            maneuver: format!("{:?}", step.maneuver),
        }
    }
}

#[derive(Debug, Serialize)]
struct NearestResponse {
    node_id: u32,
    lat: f64,
    lon: f64,
    distance_m: f64,
}

#[derive(Debug, Serialize)]
struct IsochroneResponse {
    reachable_nodes: usize,
    snap_distance_m: f64,
    boundary: Vec<[f64; 2]>,
}

#[derive(Debug, Serialize)]
pub(crate) struct ErrorResponse {
    pub error: String,
}

// === Handlers ===

async fn health_handler() -> &'static str {
    "ok"
}

/// Liveness probe — always returns 200 if the process is running.
async fn liveness_handler() -> &'static str {
    "ok"
}

/// Readiness probe — checks that a graph is loaded.
async fn readiness_handler(State(state): State<AppState>) -> (StatusCode, &'static str) {
    if state.graph.num_nodes() > 0 {
        (StatusCode::OK, "ready")
    } else {
        (StatusCode::SERVICE_UNAVAILABLE, "not ready")
    }
}

async fn route_handler(
    State(state): State<AppState>,
    Query(params): Query<RouteQuery>,
) -> Result<Json<RouteResponse>, (StatusCode, Json<ErrorResponse>)> {
    ::metrics::counter!("itinera_route_requests").increment(1);
    let from = parse_coord(&params.from).map_err(bad_request)?;
    let to = parse_coord(&params.to).map_err(bad_request)?;

    let profile = resolve_profile(params.profile.as_deref(), &state.profile)?;

    let source = state
        .graph
        .snap_within_coverage("origin", from, &profile)
        .map_err(bad_request)?;
    let target = state
        .graph
        .snap_within_coverage("destination", to, &profile)
        .map_err(bad_request)?;
    let from_snap_distance_m = snap_distance_m(&state.graph, from, &source);
    let to_snap_distance_m = snap_distance_m(&state.graph, to, &target);

    let algorithm = params.algorithm.unwrap_or_else(|| "astar".to_string());
    let hierarchy = match algorithm.as_str() {
        "ch" => Some(hierarchy_for(&state, &profile)?),
        _ => None,
    };

    let graph = state.graph.clone();
    let route: Route = run_with_permit(&state.routing_permits, move || match hierarchy {
        Some(hierarchy) => hierarchy
            .query(source, target)
            .ok_or_else(|| "no route found".to_string()),
        None if algorithm == "dijkstra" => {
            dijkstra(&graph, source, target, &profile).map_err(|e| e.to_string())
        }
        None => astar(&graph, source, target, &profile).map_err(|e| e.to_string()),
    })
    .await
    .map_err(|error| (StatusCode::NOT_FOUND, Json(ErrorResponse { error })))?;

    Ok(Json(RouteResponse {
        distance_m: route.distance_m,
        duration_s: route.duration_s,
        from_snap_distance_m,
        to_snap_distance_m,
        geometry: route.geometry.iter().map(|c| [c.lat, c.lon]).collect(),
        steps: route.steps.iter().map(StepResponse::from).collect(),
    }))
}

async fn nearest_handler(
    State(state): State<AppState>,
    Query(params): Query<NearestQuery>,
) -> Result<Json<NearestResponse>, (StatusCode, Json<ErrorResponse>)> {
    ::metrics::counter!("itinera_nearest_requests").increment(1);
    let coord = checked_coord("point", params.lat, params.lon).map_err(bad_request)?;
    let node_id = state
        .graph
        .nearest_node(coord)
        .ok_or_else(|| bad_request("graph is empty".to_string()))?;

    let node_coord = state.graph.node_coord(node_id).unwrap();
    let distance = coord.distance_to(node_coord);

    Ok(Json(NearestResponse {
        node_id: node_id.0,
        lat: node_coord.lat,
        lon: node_coord.lon,
        distance_m: distance,
    }))
}

async fn isochrone_handler(
    State(state): State<AppState>,
    Query(params): Query<IsochroneQuery>,
) -> Result<Json<IsochroneResponse>, (StatusCode, Json<ErrorResponse>)> {
    ::metrics::counter!("itinera_isochrone_requests").increment(1);
    let coord = checked_coord("origin", params.lat, params.lon).map_err(bad_request)?;
    let profile = resolve_profile(params.profile.as_deref(), &state.profile)?;
    let concavity = params.concavity.unwrap_or(DEFAULT_CONCAVITY);
    if concavity < 0.0 || concavity.is_nan() {
        return Err(bad_request(format!(
            "concavity must be zero or greater, got {concavity}"
        )));
    }

    let source = state
        .graph
        .snap_within_coverage("origin", coord, &profile)
        .map_err(bad_request)?;
    let snap_distance_m = snap_distance_m(&state.graph, coord, &source);

    let graph = state.graph.clone();
    let result = run_with_permit(&state.routing_permits, move || {
        isochrone(&graph, source, params.max_seconds, &profile, concavity)
    })
    .await;

    Ok(Json(IsochroneResponse {
        reachable_nodes: result.nodes.len(),
        snap_distance_m,
        boundary: result.boundary.iter().map(|c| [c.lat, c.lon]).collect(),
    }))
}

// === Helpers ===

pub(crate) async fn run_with_permit<T: Send + 'static>(
    permits: &Arc<Semaphore>,
    work: impl FnOnce() -> T + Send + 'static,
) -> T {
    let permit = permits
        .clone()
        .acquire_owned()
        .await
        .expect("the semaphore is never closed");
    tokio::task::spawn_blocking(move || {
        // tokio keeps running the work after its client disconnects, so the work holds the permit
        let _permit = permit;
        work()
    })
    .await
    .expect("the work ran to its end")
}

fn hierarchy_for(
    state: &AppState,
    profile: &SpeedProfile,
) -> Result<Arc<ContractionHierarchy>, (StatusCode, Json<ErrorResponse>)> {
    let hierarchy = state.ch.clone().ok_or_else(|| {
        bad_request("contraction hierarchy not available; use 'astar' or 'dijkstra'".to_string())
    })?;
    if hierarchy.profile != *profile {
        return Err(bad_request(format!(
            "the contraction hierarchy has {:?} travel times, which do not match the requested \
             {:?} profile; use 'astar' or 'dijkstra', or run `itinera preprocess` for that profile",
            hierarchy.profile.mode, profile.mode
        )));
    }
    Ok(hierarchy)
}

fn snap_distance_m(graph: &Graph, requested: Coord, snapped: &RoadPoint) -> f64 {
    requested.distance_to(graph.road_point_coord(snapped))
}

pub(crate) fn parse_coord(s: &str) -> Result<Coord, String> {
    let parts: Vec<&str> = s.split(',').collect();
    if parts.len() != 2 {
        return Err(format!(
            "invalid coordinate format: '{s}', expected 'lat,lon'"
        ));
    }
    let lat = parts[0]
        .trim()
        .parse::<f64>()
        .map_err(|e| format!("invalid latitude: {e}"))?;
    let lon = parts[1]
        .trim()
        .parse::<f64>()
        .map_err(|e| format!("invalid longitude: {e}"))?;
    checked_coord(&format!("'{s}'"), lat, lon)
}

pub(crate) fn checked_coord(label: &str, lat: f64, lon: f64) -> Result<Coord, String> {
    if !(-90.0..=90.0).contains(&lat) {
        return Err(format!(
            "the latitude of {label} is {lat:?}, expected -90 to 90"
        ));
    }
    if !(-180.0..=180.0).contains(&lon) {
        return Err(format!(
            "the longitude of {label} is {lon:?}, expected -180 to 180"
        ));
    }
    Ok(Coord::new(lat, lon))
}

pub(crate) fn resolve_profile(
    name: Option<&str>,
    default: &SpeedProfile,
) -> Result<SpeedProfile, (StatusCode, Json<ErrorResponse>)> {
    match name {
        Some(name) => SpeedProfile::from_name(name).ok_or_else(|| {
            bad_request(format!(
                "unknown profile '{name}'; valid options: car, bicycle, pedestrian, truck"
            ))
        }),
        None => Ok(default.clone()),
    }
}

pub(crate) fn bad_request(msg: String) -> (StatusCode, Json<ErrorResponse>) {
    (StatusCode::BAD_REQUEST, Json(ErrorResponse { error: msg }))
}

// === Delivery Optimization ===

#[derive(Debug, Deserialize)]
struct DeliveryOptimizeRequest {
    depot: LatLng,
    stops: Vec<DeliveryStop>,
    #[serde(default = "default_true")]
    return_to_depot: bool,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Deserialize)]
struct DeliveryStop {
    id: String,
    lat: f64,
    lng: f64,
}

#[derive(Debug, Deserialize)]
struct LatLng {
    lat: f64,
    lng: f64,
}

#[derive(Debug, Serialize)]
struct DeliveryOptimizeResponse {
    ordered_stops: Vec<OrderedStop>,
    total_distance_m: f64,
    estimated_duration_s: f64,
    geometry: Vec<[f64; 2]>,
}

#[derive(Debug, Serialize)]
struct OrderedStop {
    id: String,
    lat: f64,
    lng: f64,
    sequence: usize,
}

const MAX_DELIVERY_STOPS: usize = 100;
const MAX_STOP_FROM_ROAD_M: f64 = 500.0;

struct PlannedTrip {
    order: Vec<usize>,
    distance_m: f64,
    duration_s: f64,
    line: Vec<Coord>,
}

async fn delivery_optimize(
    State(state): State<AppState>,
    Json(req): Json<DeliveryOptimizeRequest>,
) -> Result<Json<DeliveryOptimizeResponse>, (StatusCode, Json<ErrorResponse>)> {
    ::metrics::counter!("itinera_delivery_requests").increment(1);
    if req.stops.is_empty() {
        return Err(bad_request("at least one stop required".into()));
    }
    if req.stops.len() > MAX_DELIVERY_STOPS {
        return Err(bad_request(format!(
            "{} stops requested, max {MAX_DELIVERY_STOPS}",
            req.stops.len()
        )));
    }

    // the closest road to an address can be a private driveway or a one-way dead end
    let has_way_back = edges_with_a_way_back(&state).await;
    let snap = |label: String, lat: f64, lon: f64| {
        let coord = checked_coord(&label, lat, lon).map_err(bad_request)?;
        let point = state
            .graph
            .snap_to_edges(&label, coord, &state.profile, |edge| has_way_back[edge])
            .map_err(bad_request)?;
        let distance_m = snap_distance_m(&state.graph, coord, &point);
        if distance_m > MAX_STOP_FROM_ROAD_M {
            return Err(bad_request(format!(
                "{label} is {distance_m:.0} m from the closest road of the network, max \
                 {MAX_STOP_FROM_ROAD_M}"
            )));
        }
        Ok(point)
    };
    let mut places = vec![snap("the depot".into(), req.depot.lat, req.depot.lng)?];
    for (stop, number) in req.stops.iter().zip(1..) {
        places.push(snap(format!("stop {number}"), stop.lat, stop.lng)?);
    }

    let places = Arc::new(places);
    let mut seconds = Vec::with_capacity(places.len());
    // one permit for each row, so a request with many stops lets the others in between
    for place in 0..places.len() {
        let (state, places) = (state.clone(), places.clone());
        let row = run_with_permit(&state.network_analysis_permits.clone(), move || {
            seconds_to_every_place(&state.graph, &places, place, &state.profile)
        })
        .await
        .map_err(bad_request)?;
        seconds.push(row);
    }
    let graph = state.graph.clone();
    let profile = state.profile.clone();
    let trip = run_with_permit(&state.network_analysis_permits, move || {
        plan_trip(&graph, &places, &seconds, req.return_to_depot, &profile)
    })
    .await
    .map_err(bad_request)?;

    let ordered_stops = trip
        .order
        .iter()
        .zip(1..)
        .map(|(&place, sequence)| {
            let stop = &req.stops[place - 1];
            OrderedStop {
                id: stop.id.clone(),
                lat: stop.lat,
                lng: stop.lng,
                sequence,
            }
        })
        .collect();

    Ok(Json(DeliveryOptimizeResponse {
        ordered_stops,
        total_distance_m: trip.distance_m,
        estimated_duration_s: trip.duration_s,
        geometry: trip.line.iter().map(|c| [c.lat, c.lon]).collect(),
    }))
}

fn seconds_to_every_place(
    graph: &Graph,
    places: &[RoadPoint],
    origin: usize,
    profile: &SpeedProfile,
) -> Result<Vec<f64>, String> {
    let origins = std::slice::from_ref(&places[origin]);
    let row = network_analysis::od_matrix(graph, origins, places, profile);
    if row.len() == places.len() {
        return Ok(row.iter().map(|entry| entry.cost).collect());
    }
    let (reached, missing): (Vec<usize>, Vec<usize>) = (0..places.len())
        .partition(|&place| row.iter().any(|entry| entry.destination_index == place));
    // the smaller group is the one away from the other places
    let cut_off = if reached.len() < missing.len() {
        reached[reached.len() - 1]
    } else {
        missing[0]
    };
    Err(match cut_off {
        0 => "no road joins the depot with every stop in both directions".to_string(),
        stop => format!("no road joins stop {stop} with the other places in both directions"),
    })
}

fn plan_trip(
    graph: &Graph,
    places: &[RoadPoint],
    seconds: &[Vec<f64>],
    return_to_depot: bool,
    profile: &SpeedProfile,
) -> Result<PlannedTrip, String> {
    let trip = fastest_stop_order(seconds, return_to_depot);
    let mut visited = vec![0];
    visited.extend(&trip.order);
    if return_to_depot {
        visited.push(0);
    }
    let mut distance_m = 0.0;
    let mut line: Vec<Coord> = Vec::new();
    for leg in visited.windows(2) {
        let (from, to) = (places[leg[0]].clone(), places[leg[1]].clone());
        let route = astar(graph, from, to, profile).map_err(|error| error.to_string())?;
        distance_m += route.distance_m;
        line.extend(route.geometry);
    }
    line.dedup();
    Ok(PlannedTrip {
        order: trip.order,
        distance_m,
        duration_s: trip.duration_s,
        line,
    })
}

// === Network Analysis ===

// od matrix and closest facility run one search per origin or demand point, so every request
// is capped up front
const MAX_NETWORK_POINTS: usize = 100;
const MAX_NETWORK_PAIRS: usize = 2500;

#[derive(Debug, Clone, Copy, Deserialize)]
struct Point {
    lat: f64,
    lon: f64,
}

#[derive(Debug, Deserialize)]
struct OdMatrixRequest {
    origins: Vec<Point>,
    destinations: Vec<Point>,
    profile: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ClosestFacilityRequest {
    demand_points: Vec<Point>,
    facilities: Vec<Point>,
    profile: Option<String>,
}

#[derive(Debug, Serialize)]
struct OdMatrixResponse {
    entries: Vec<OdEntryResponse>,
}

#[derive(Debug, Serialize)]
struct OdEntryResponse {
    origin_index: usize,
    destination_index: usize,
    duration_s: f64,
}

#[derive(Debug, Serialize)]
struct ClosestFacilityResponse {
    assignments: Vec<FacilityAssignment>,
    /// Demand points with no reachable facility.
    unreachable: usize,
}

#[derive(Debug, Serialize)]
struct FacilityAssignment {
    demand_index: usize,
    facility_index: usize,
    duration_s: f64,
}

async fn network_od_matrix(
    State(state): State<AppState>,
    Json(req): Json<OdMatrixRequest>,
) -> Result<Json<OdMatrixResponse>, (StatusCode, Json<ErrorResponse>)> {
    ::metrics::counter!("itinera_network_od_matrix_requests").increment(1);
    let profile = resolve_profile(req.profile.as_deref(), &state.profile)?;
    check_points("origins", &req.origins)?;
    check_points("destinations", &req.destinations)?;
    check_pairs(req.origins.len() * req.destinations.len())?;

    let origins = snap_points(&state.graph, "origin", &req.origins, &profile)?;
    let destinations = snap_points(&state.graph, "destination", &req.destinations, &profile)?;

    let graph = state.graph.clone();
    let entries = run_with_permit(&state.network_analysis_permits, move || {
        network_analysis::od_matrix(&graph, &origins, &destinations, &profile)
    })
    .await
    .into_iter()
    .map(|entry| OdEntryResponse {
        origin_index: entry.origin_index,
        destination_index: entry.destination_index,
        duration_s: entry.cost,
    })
    .collect();

    Ok(Json(OdMatrixResponse { entries }))
}

async fn network_closest_facility(
    State(state): State<AppState>,
    Json(req): Json<ClosestFacilityRequest>,
) -> Result<Json<ClosestFacilityResponse>, (StatusCode, Json<ErrorResponse>)> {
    ::metrics::counter!("itinera_network_closest_facility_requests").increment(1);
    let profile = resolve_profile(req.profile.as_deref(), &state.profile)?;
    check_points("demand_points", &req.demand_points)?;
    check_points("facilities", &req.facilities)?;
    check_pairs(req.demand_points.len() * req.facilities.len())?;

    let demand = snap_points(&state.graph, "demand point", &req.demand_points, &profile)?;
    let facilities = snap_points(&state.graph, "facility", &req.facilities, &profile)?;

    let graph = state.graph.clone();
    let results = run_with_permit(&state.network_analysis_permits, move || {
        network_analysis::closest_facility(&graph, &demand, &facilities, &profile)
    })
    .await;
    let unreachable = req.demand_points.len() - results.len();

    let assignments: Vec<FacilityAssignment> = results
        .into_iter()
        .map(|r| FacilityAssignment {
            demand_index: r.demand_index,
            facility_index: r.facility_index,
            duration_s: r.cost,
        })
        .collect();

    Ok(Json(ClosestFacilityResponse {
        assignments,
        unreachable,
    }))
}

fn check_points(name: &str, points: &[Point]) -> Result<(), (StatusCode, Json<ErrorResponse>)> {
    if points.is_empty() {
        return Err(bad_request(format!("{name} must not be empty")));
    }
    if points.len() > MAX_NETWORK_POINTS {
        return Err(bad_request(format!(
            "{name} has {} points, max {MAX_NETWORK_POINTS}",
            points.len()
        )));
    }
    Ok(())
}

fn check_pairs(pairs: usize) -> Result<(), (StatusCode, Json<ErrorResponse>)> {
    if pairs > MAX_NETWORK_PAIRS {
        return Err(bad_request(format!(
            "{pairs} pairs requested, max {MAX_NETWORK_PAIRS}"
        )));
    }
    Ok(())
}

fn snap_points(
    graph: &Graph,
    label: &str,
    points: &[Point],
    profile: &SpeedProfile,
) -> Result<Vec<RoadPoint>, (StatusCode, Json<ErrorResponse>)> {
    points
        .iter()
        .map(|p| {
            checked_coord(label, p.lat, p.lon)
                .and_then(|coord| graph.snap_within_coverage(label, coord, profile))
                .map_err(bad_request)
        })
        .collect()
}
