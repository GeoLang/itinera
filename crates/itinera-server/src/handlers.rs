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
    ContractionHierarchy, DEFAULT_CONCAVITY, Route, RouteStep, astar, dijkstra, isochrone,
    network_analysis, vrp,
};
use itinera_graph::{Coord, Graph, RoadPoint, SpeedProfile};
use itinera_match::{GpsPoint, MapMatchRequest, MapMatchResult, match_trace};

use crate::metrics;
use crate::state::{AppState, MatchNetwork, MatchNetworks};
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
        .route("/network/components", post(network_components))
        .route("/network/od-matrix", post(network_od_matrix))
        .route("/network/closest-facility", post(network_closest_facility))
        .route("/network/betweenness", post(network_betweenness))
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

fn resolve_profile(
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

// === Map Matching ===

// the matcher scores every candidate pair between consecutive points, so both the
// trace length and the radius that decides how many candidates a point has are capped
const MAX_MATCH_TRACE_POINTS: usize = 1000;
const DEFAULT_MATCH_SEARCH_RADIUS_M: f64 = 50.0;
const MAX_MATCH_SEARCH_RADIUS_M: f64 = 1000.0;

#[derive(Debug, Deserialize)]
struct MatchRequest {
    trace: Vec<TracePoint>,
    /// Profile: "driving" (default), "walking", "cycling"
    profile: Option<String>,
    /// How far from a trace point to look for roads (default 50).
    search_radius_m: Option<f64>,
}

#[derive(Debug, Deserialize)]
struct TracePoint {
    lat: f64,
    lon: f64,
    timestamp: Option<f64>,
    accuracy_m: Option<f64>,
    speed_mps: Option<f64>,
    bearing_deg: Option<f64>,
}

async fn match_handler(
    State(state): State<AppState>,
    Json(req): Json<MatchRequest>,
) -> Result<Json<MapMatchResult>, (StatusCode, Json<ErrorResponse>)> {
    ::metrics::counter!("itinera_match_requests").increment(1);
    let network = resolve_match_network(req.profile.as_deref(), &state.match_networks)?;
    let search_radius_m = resolve_search_radius(req.search_radius_m)?;

    if req.trace.is_empty() {
        return Err(bad_request("trace must not be empty".to_string()));
    }
    if req.trace.len() > MAX_MATCH_TRACE_POINTS {
        return Err(bad_request(format!(
            "trace has {} points, max {MAX_MATCH_TRACE_POINTS}",
            req.trace.len()
        )));
    }

    for (index, point) in req.trace.iter().enumerate() {
        checked_coord(&format!("trace point {index}"), point.lat, point.lon)
            .map_err(bad_request)?;
    }

    let request = MapMatchRequest {
        trace: req
            .trace
            .iter()
            .map(|p| GpsPoint {
                latitude: p.lat,
                longitude: p.lon,
                timestamp: p.timestamp,
                accuracy_m: p.accuracy_m,
                speed_mps: p.speed_mps,
                bearing_deg: p.bearing_deg,
            })
            .collect(),
        search_radius_m,
    };

    let graph = state.graph.clone();
    let matched = run_with_permit(&state.routing_permits, move || {
        match_trace(&request, network.roads(&graph))
    });
    Ok(Json(matched.await))
}

fn resolve_match_network(
    name: Option<&str>,
    networks: &MatchNetworks,
) -> Result<Arc<MatchNetwork>, (StatusCode, Json<ErrorResponse>)> {
    match name {
        None | Some("driving") => Ok(networks.driving.clone()),
        Some("walking") => Ok(networks.walking.clone()),
        Some("cycling") => Ok(networks.cycling.clone()),
        Some(name) => Err(bad_request(format!(
            "unknown profile '{name}'; valid options: driving, walking, cycling"
        ))),
    }
}

fn resolve_search_radius(radius_m: Option<f64>) -> Result<f64, (StatusCode, Json<ErrorResponse>)> {
    let radius_m = radius_m.unwrap_or(DEFAULT_MATCH_SEARCH_RADIUS_M);
    if radius_m <= 0.0 || radius_m > MAX_MATCH_SEARCH_RADIUS_M || radius_m.is_nan() {
        return Err(bad_request(format!(
            "search_radius_m must be greater than 0 and at most {MAX_MATCH_SEARCH_RADIUS_M}"
        )));
    }
    Ok(radius_m)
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
}

#[derive(Debug, Serialize)]
struct OrderedStop {
    id: String,
    lat: f64,
    lng: f64,
    sequence: usize,
}

async fn delivery_optimize(
    State(state): State<AppState>,
    Json(req): Json<DeliveryOptimizeRequest>,
) -> Result<Json<DeliveryOptimizeResponse>, (StatusCode, Json<ErrorResponse>)> {
    ::metrics::counter!("itinera_delivery_requests").increment(1);
    if req.stops.is_empty() {
        return Err(bad_request("at least one stop required".into()));
    }
    if req.stops.len() > 500 {
        return Err(bad_request("max 500 stops supported".into()));
    }

    checked_coord("the depot", req.depot.lat, req.depot.lng).map_err(bad_request)?;
    for stop in &req.stops {
        checked_coord(&format!("stop '{}'", stop.id), stop.lat, stop.lng).map_err(bad_request)?;
    }

    let depot = vrp::Stop {
        id: "depot".into(),
        lat: req.depot.lat,
        lng: req.depot.lng,
    };
    let stops: Vec<vrp::Stop> = req
        .stops
        .iter()
        .map(|s| vrp::Stop {
            id: s.id.clone(),
            lat: s.lat,
            lng: s.lng,
        })
        .collect();

    let (result, stops) = run_with_permit(&state.routing_permits, move || {
        let result = vrp::optimize_route(&depot, &stops, req.return_to_depot);
        (result, stops)
    })
    .await;

    let ordered_stops: Vec<OrderedStop> = result
        .order
        .iter()
        .enumerate()
        .map(|(seq, &idx)| OrderedStop {
            id: stops[idx].id.clone(),
            lat: stops[idx].lat,
            lng: stops[idx].lng,
            sequence: seq + 1,
        })
        .collect();

    // Rough duration estimate: assume 30 km/h average for urban delivery
    let duration_s = result.total_distance / (30_000.0 / 3600.0);

    Ok(Json(DeliveryOptimizeResponse {
        ordered_stops,
        total_distance_m: result.total_distance,
        estimated_duration_s: duration_s,
    }))
}

// === Network Analysis ===

// od matrix, closest facility and betweenness run one search per origin, demand point or
// sampled source, so every request is capped up front
const MAX_NETWORK_POINTS: usize = 100;
const MAX_NETWORK_PAIRS: usize = 2500;
const MAX_BETWEENNESS_SAMPLE: usize = 1000;
const MAX_TOP_K: usize = 1000;
const DEFAULT_TOP_K: usize = 20;
const DEFAULT_BETWEENNESS_SAMPLE: usize = 64;

#[derive(Debug, Clone, Copy, Deserialize)]
struct Point {
    lat: f64,
    lon: f64,
}

#[derive(Debug, Default, Deserialize)]
struct ComponentsRequest {
    /// Number of components to return, largest first (default 20).
    top_k: Option<usize>,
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

#[derive(Debug, Deserialize)]
struct BetweennessRequest {
    /// Number of source nodes to sample (default 64).
    sample_size: Option<usize>,
    /// Number of nodes to return, highest score first (default 20).
    top_k: Option<usize>,
    profile: Option<String>,
}

#[derive(Debug, Serialize)]
struct ComponentsResponse {
    num_nodes: usize,
    num_components: u32,
    largest_component_size: usize,
    components: Vec<ComponentSummary>,
}

#[derive(Debug, Serialize)]
struct ComponentSummary {
    component_id: u32,
    size: usize,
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

#[derive(Debug, Serialize)]
struct BetweennessResponse {
    sampled_sources: usize,
    nodes: Vec<CentralityEntry>,
}

#[derive(Debug, Serialize)]
struct CentralityEntry {
    node_id: u32,
    lat: f64,
    lon: f64,
    score: f64,
}

async fn network_components(
    State(state): State<AppState>,
    body: Option<Json<ComponentsRequest>>,
) -> Result<Json<ComponentsResponse>, (StatusCode, Json<ErrorResponse>)> {
    ::metrics::counter!("itinera_network_components_requests").increment(1);
    let req = body.map(|Json(req)| req).unwrap_or_default();
    let top_k = resolve_top_k(req.top_k)?;

    let graph = state.graph.clone();
    let result = run_with_permit(&state.network_analysis_permits, move || {
        network_analysis::connected_components(&graph)
    })
    .await;

    let mut components: Vec<ComponentSummary> = result
        .component_sizes
        .iter()
        .map(|(&component_id, &size)| ComponentSummary { component_id, size })
        .collect();
    components.sort_by(|a, b| {
        b.size
            .cmp(&a.size)
            .then_with(|| a.component_id.cmp(&b.component_id))
    });
    let largest_component_size = components.first().map_or(0, |c| c.size);
    components.truncate(top_k);

    Ok(Json(ComponentsResponse {
        num_nodes: state.graph.num_nodes(),
        num_components: result.num_components,
        largest_component_size,
        components,
    }))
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

async fn network_betweenness(
    State(state): State<AppState>,
    Json(req): Json<BetweennessRequest>,
) -> Result<Json<BetweennessResponse>, (StatusCode, Json<ErrorResponse>)> {
    ::metrics::counter!("itinera_network_betweenness_requests").increment(1);
    let profile = resolve_profile(req.profile.as_deref(), &state.profile)?;
    let top_k = resolve_top_k(req.top_k)?;

    let sample_size = req.sample_size.unwrap_or(DEFAULT_BETWEENNESS_SAMPLE);
    if sample_size == 0 || sample_size > MAX_BETWEENNESS_SAMPLE {
        return Err(bad_request(format!(
            "sample_size must be between 1 and {MAX_BETWEENNESS_SAMPLE}"
        )));
    }

    let graph = state.graph.clone();
    let scores = run_with_permit(&state.network_analysis_permits, move || {
        network_analysis::betweenness_centrality(&graph, &profile, sample_size)
    })
    .await;

    let mut nodes: Vec<CentralityEntry> = scores
        .into_iter()
        .filter_map(|(node, score)| {
            let coord = state.graph.node_coord(node)?;
            Some(CentralityEntry {
                node_id: node.0,
                lat: coord.lat,
                lon: coord.lon,
                score,
            })
        })
        .collect();
    nodes.sort_by(|a, b| {
        b.score
            .total_cmp(&a.score)
            .then_with(|| a.node_id.cmp(&b.node_id))
    });
    nodes.truncate(top_k);

    Ok(Json(BetweennessResponse {
        sampled_sources: sample_size.min(state.graph.num_nodes()),
        nodes,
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

fn resolve_top_k(top_k: Option<usize>) -> Result<usize, (StatusCode, Json<ErrorResponse>)> {
    let top_k = top_k.unwrap_or(DEFAULT_TOP_K);
    if top_k == 0 || top_k > MAX_TOP_K {
        return Err(bad_request(format!(
            "top_k must be between 1 and {MAX_TOP_K}"
        )));
    }
    Ok(top_k)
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
