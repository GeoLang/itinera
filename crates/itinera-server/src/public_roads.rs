use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{Query, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Json};
use serde::{Deserialize, Serialize};
use tokio::sync::{OnceCell, Semaphore};

use itinera_core::{SeparatePart, busiest_roads, separate_parts};
use itinera_graph::{Graph, SERVICE_CLASS, SpeedProfile, road_class_name};

use crate::handlers::{ErrorResponse, bad_request, resolve_profile, run_with_permit};
use crate::state::AppState;

const SAMPLED_STARTS: usize = 128;
const MAX_JUNCTIONS: usize = 1_000_000;
const LISTED_ROADS: usize = 1000;
const LISTED_PARTS: usize = 1000;

const TRAVEL_MODE_COUNT: usize = 4;

#[derive(Clone, Default)]
struct AnswerPerMode([Arc<OnceCell<Bytes>>; TRAVEL_MODE_COUNT]);

#[derive(Clone)]
pub(crate) struct PublicRoads {
    busiest: AnswerPerMode,
    cut_off: AnswerPerMode,
    main_part: Arc<OnceCell<Arc<Vec<bool>>>>,
    // the first answer of a mode can take a minute, and other requests keep their permits
    permit: Arc<Semaphore>,
}

impl Default for PublicRoads {
    fn default() -> Self {
        Self {
            busiest: AnswerPerMode::default(),
            cut_off: AnswerPerMode::default(),
            main_part: Arc::default(),
            permit: Arc::new(Semaphore::new(1)),
        }
    }
}

pub(crate) async fn edges_of_the_main_part(state: &AppState) -> Arc<Vec<bool>> {
    let main_part = state.public_roads.main_part.get_or_init(|| {
        let (graph, profile) = (state.graph.clone(), state.profile.clone());
        run_with_permit(&state.public_roads.permit, move || {
            let mut is_main = vec![false; graph.num_edges()];
            if let Some(longest) = separate_parts(&graph, &profile).first() {
                for &edge_index in &longest.edge_indices {
                    is_main[edge_index] = true;
                }
            }
            Arc::new(is_main)
        })
    });
    main_part.await.clone()
}

#[derive(Debug, Deserialize)]
pub(crate) struct ProfileQuery {
    profile: Option<String>,
}

#[derive(Debug, Serialize)]
struct BusiestRoadsResponse {
    junctions: usize,
    sampled_starts: usize,
    roads: Vec<BusyRoad>,
}

#[derive(Debug, Serialize)]
struct BusyRoad {
    name: Option<String>,
    road_class: &'static str,
    share_of_trips: f64,
    distance_m: f64,
    line: Vec<[f64; 2]>,
}

#[derive(Debug, Serialize)]
struct CutOffRoadsResponse {
    main_part_m: f64,
    part_count: usize,
    service_only_part_count: usize,
    cut_off_m: f64,
    parts: Vec<CutOffPart>,
}

#[derive(Debug, Serialize)]
struct CutOffPart {
    junctions: usize,
    distance_m: f64,
    longest_named_road: Option<String>,
    lines: Vec<Vec<[f64; 2]>>,
}

type Failure = (StatusCode, Json<ErrorResponse>);

pub(crate) async fn busiest_roads_handler(
    State(state): State<AppState>,
    Query(query): Query<ProfileQuery>,
) -> Result<impl IntoResponse, Failure> {
    ::metrics::counter!("itinera_network_busiest_roads_requests").increment(1);
    let junctions = state.graph.num_nodes();
    if junctions > MAX_JUNCTIONS {
        return Err(bad_request(format!(
            "the loaded road network has {junctions} junctions, and the busiest roads are \
             computed for at most {MAX_JUNCTIONS}. Import a smaller area."
        )));
    }
    let profile = resolve_profile(query.profile.as_deref(), &state.profile)?;
    let answers = state.public_roads.busiest.clone();
    Ok(kept_answer(state, answers, profile, busiest_roads_answer).await)
}

pub(crate) async fn cut_off_roads_handler(
    State(state): State<AppState>,
    Query(query): Query<ProfileQuery>,
) -> Result<impl IntoResponse, Failure> {
    ::metrics::counter!("itinera_network_cut_off_roads_requests").increment(1);
    let profile = resolve_profile(query.profile.as_deref(), &state.profile)?;
    let answers = state.public_roads.cut_off.clone();
    Ok(kept_answer(state, answers, profile, cut_off_roads_answer).await)
}

async fn kept_answer<T: Serialize + 'static>(
    state: AppState,
    AnswerPerMode(answers): AnswerPerMode,
    profile: SpeedProfile,
    compute: fn(&Graph, &SpeedProfile) -> T,
) -> impl IntoResponse {
    // axum drops the handler of a client that disconnects, and the next request then starts over
    let answer = tokio::spawn(async move {
        answers[profile.mode as usize]
            .get_or_init(|| {
                let graph = state.graph.clone();
                run_with_permit(&state.public_roads.permit, move || {
                    let answer = compute(&graph, &profile);
                    Bytes::from(serde_json::to_vec(&answer).expect("the answer has string keys"))
                })
            })
            .await
            .clone()
    })
    .await
    .expect("the answer was computed");
    ([(header::CONTENT_TYPE, "application/json")], answer)
}

fn busiest_roads_answer(graph: &Graph, profile: &SpeedProfile) -> BusiestRoadsResponse {
    let busiest = busiest_roads(graph, profile, SAMPLED_STARTS);
    BusiestRoadsResponse {
        junctions: busiest.junctions,
        sampled_starts: busiest.sampled_starts,
        roads: busiest
            .roads
            .into_iter()
            .take(LISTED_ROADS)
            .map(|busy| {
                let edge = &graph.edges[busy.edge_index];
                BusyRoad {
                    name: edge.name.clone(),
                    road_class: road_class_name(edge.road_class),
                    share_of_trips: busy.share_of_trips,
                    distance_m: edge.distance_m,
                    line: line_of(graph, busy.edge_index),
                }
            })
            .collect(),
    }
}

fn cut_off_roads_answer(graph: &Graph, profile: &SpeedProfile) -> CutOffRoadsResponse {
    let parts = separate_parts(graph, profile);
    let (service_only, cut_off): (Vec<&SeparatePart>, Vec<&SeparatePart>) =
        parts.iter().skip(1).partition(|part| {
            part.edge_indices
                .iter()
                .all(|&edge_index| graph.edges[edge_index].road_class == SERVICE_CLASS)
        });
    CutOffRoadsResponse {
        main_part_m: parts.first().map_or(0.0, |part| part.length_m),
        part_count: cut_off.len(),
        service_only_part_count: service_only.len(),
        cut_off_m: cut_off.iter().map(|part| part.length_m).sum(),
        parts: cut_off
            .iter()
            .take(LISTED_PARTS)
            .map(|part| CutOffPart {
                junctions: part.junctions,
                distance_m: part.length_m,
                longest_named_road: part
                    .edge_indices
                    .iter()
                    .map(|&edge_index| &graph.edges[edge_index])
                    .filter(|edge| edge.name.is_some())
                    .max_by(|left, right| left.distance_m.total_cmp(&right.distance_m))
                    .and_then(|edge| edge.name.clone()),
                lines: part
                    .edge_indices
                    .iter()
                    .map(|&edge_index| line_of(graph, edge_index))
                    .collect(),
            })
            .collect(),
    }
}

fn line_of(graph: &Graph, edge_index: usize) -> Vec<[f64; 2]> {
    graph
        .edge_line(&graph.edges[edge_index])
        .iter()
        .map(|coord| [coord.lat, coord.lon])
        .collect()
}
