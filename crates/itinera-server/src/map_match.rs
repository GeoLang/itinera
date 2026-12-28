use axum::{extract::State, http::StatusCode, response::Json};
use serde::{Deserialize, Serialize};

use itinera_graph::Coord;
use itinera_match::{DrivenRoad, MatchedTrace, match_trace};

use crate::handlers::{
    ErrorResponse, bad_request, checked_coord, resolve_profile, run_with_permit,
};
use crate::state::AppState;

const MAX_TRACE_POINTS: usize = 20_000;

#[derive(Debug, Deserialize)]
pub(crate) struct MatchRequest {
    trace: Vec<TracePoint>,
    profile: Option<String>,
}

#[derive(Debug, Deserialize)]
struct TracePoint {
    lat: f64,
    lon: f64,
}

#[derive(Debug, Serialize)]
pub(crate) struct MatchResponse {
    distance_m: f64,
    mean_distance_from_road_m: f64,
    points_without_road: usize,
    gap_count: usize,
    roads: Vec<DrivenRoadResponse>,
}

#[derive(Debug, Serialize)]
struct DrivenRoadResponse {
    name: Option<String>,
    road_class: &'static str,
    distance_m: f64,
    lines: Vec<Vec<[f64; 2]>>,
}

impl From<DrivenRoad> for DrivenRoadResponse {
    fn from(road: DrivenRoad) -> Self {
        Self {
            name: road.name,
            road_class: road.road_class,
            distance_m: road.distance_m,
            lines: road
                .lines
                .iter()
                .map(|line| line.iter().map(|coord| [coord.lat, coord.lon]).collect())
                .collect(),
        }
    }
}

pub(crate) async fn match_handler(
    State(state): State<AppState>,
    Json(request): Json<MatchRequest>,
) -> Result<Json<MatchResponse>, (StatusCode, Json<ErrorResponse>)> {
    ::metrics::counter!("itinera_match_requests").increment(1);
    let profile = resolve_profile(request.profile.as_deref(), &state.profile)?;
    if request.trace.is_empty() {
        return Err(bad_request("trace must not be empty".to_string()));
    }
    if request.trace.len() > MAX_TRACE_POINTS {
        return Err(bad_request(format!(
            "trace has {} points, max {MAX_TRACE_POINTS}",
            request.trace.len()
        )));
    }
    let trace = request
        .trace
        .iter()
        .enumerate()
        .map(|(index, point)| checked_coord(&format!("trace point {index}"), point.lat, point.lon))
        .collect::<Result<Vec<Coord>, String>>()
        .map_err(bad_request)?;

    let graph = state.graph.clone();
    let matched = run_with_permit(&state.network_analysis_permits, move || {
        match_trace(&graph, &profile, &trace)
    })
    .await;
    let MatchedTrace {
        distance_m,
        roads,
        mean_distance_from_road_m,
        points_without_road,
        gap_count,
    } = matched.ok_or_else(|| {
        bad_request("no point of the trace is within 50 m of a road of the loaded network".into())
    })?;
    Ok(Json(MatchResponse {
        distance_m,
        mean_distance_from_road_m,
        points_without_road,
        gap_count,
        roads: roads.into_iter().map(DrivenRoadResponse::from).collect(),
    }))
}
