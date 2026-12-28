//! HTTP tests for the map matching endpoint.

use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use itinera_graph::{
    Coord, DrivingConditions, Edge, Graph, Node, NodeId, SpeedProfile, TravelMode, TravelModes,
};
use itinera_server::{AppState, router};
use serde_json::{Value, json};
use tower::ServiceExt;

const WEST_SIDE: &str = "West Side";
const NORTH_SIDE: &str = "North Side";
const EAST_SIDE: &str = "East Side";
const SOUTH_SIDE: &str = "South Side";

fn node(id: u32, lat: f64, lon: f64) -> Node {
    Node {
        id: NodeId(id),
        coord: Coord::new(lat, lon),
        osm_id: i64::from(id) + 100,
    }
}

/// Bidirectional edge pair, both directions carrying the same name and way id.
fn bidi(from: u32, to: u32, distance_m: f64, way_id: i64, name: &str) -> Vec<Edge> {
    let edge = |from: u32, to: u32, runs_against_way: bool| Edge {
        from: NodeId(from),
        to: NodeId(to),
        distance_m,
        duration_s: 0.0,
        way_id,
        road_class: 5,
        driving_conditions: DrivingConditions {
            speed_limit_kmh: Some(40.0),
            ..DrivingConditions::default()
        },
        oneway: false,
        runs_against_way,
        open_to: TravelModes::ALL,
        name: Some(name.to_string()),
        geometry: Vec::new(),
    };
    vec![edge(from, to, false), edge(to, from, true)]
}

/// Diamond graph with a named road on each side.
///
/// ```text
///   1 -- North -- 3
///   |             |
///  West          East
///   |             |
///   0 -- South -- 2
/// ```
fn diamond() -> Graph {
    let nodes = vec![
        node(0, 48.00, 2.00),
        node(1, 48.01, 2.00),
        node(2, 48.00, 2.01),
        node(3, 48.01, 2.01),
    ];
    let mut edges = bidi(0, 1, 1000.0, 1, WEST_SIDE);
    edges.extend(bidi(1, 3, 1000.0, 2, NORTH_SIDE));
    edges.extend(bidi(0, 2, 3000.0, 3, SOUTH_SIDE));
    edges.extend(bidi(2, 3, 3000.0, 4, EAST_SIDE));
    Graph::build(nodes, edges)
}

async fn post_match(body: Value) -> (StatusCode, Value) {
    post_match_on(diamond(), body).await
}

async fn post_match_on(graph: Graph, body: Value) -> (StatusCode, Value) {
    post_match_to(AppState::new(graph, SpeedProfile::car()), body).await
}

async fn post_match_to(state: AppState, body: Value) -> (StatusCode, Value) {
    let request = Request::builder()
        .method("POST")
        .uri("/match")
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .unwrap();
    let response = router(state).oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (status, serde_json::from_slice(&bytes).unwrap())
}

fn trace_point(lat: f64, lon: f64) -> Value {
    json!({ "lat": lat, "lon": lon })
}

fn road_names(body: &Value) -> Vec<&str> {
    body["roads"]
        .as_array()
        .unwrap()
        .iter()
        .map(|road| road["name"].as_str().unwrap())
        .collect()
}

#[tokio::test]
async fn a_trace_around_a_corner_follows_both_roads_to_the_junction() {
    let (status, body) = post_match(json!({
        "trace": [trace_point(48.0050, 2.00001), trace_point(48.0099, 2.00300)],
    }))
    .await;

    assert_eq!(status, StatusCode::OK);
    let lines: Vec<&Value> = body["roads"]
        .as_array()
        .unwrap()
        .iter()
        .map(|road| &road["lines"])
        .collect();
    assert_eq!(road_names(&body), [WEST_SIDE, NORTH_SIDE]);
    assert_eq!(lines[0], &json!([[[48.005, 2.0], [48.01, 2.0]]]));
    assert_eq!(lines[1], &json!([[[48.01, 2.0], [48.01, 2.003]]]));
    // half of West Side and 3 tenths of North Side, 1000 m each
    let distances = [0, 1].map(|index| body["roads"][index]["distance_m"].as_f64().unwrap());
    assert!((distances[0] - 500.0).abs() < 0.01, "{distances:?}");
    assert!((distances[1] - 300.0).abs() < 0.01, "{distances:?}");
    assert!((body["distance_m"].as_f64().unwrap() - 800.0).abs() < 0.01);
    assert_eq!(body["gap_count"], 0);
}

const CYCLEWAY_CLASS: u8 = 9;
const FOOTWAY_CLASS: u8 = 10;

/// West Side with a cycleway 7 m and a footway without a bicycle tag 15 m east of it.
fn street_beside_a_cycleway_and_a_footway() -> Graph {
    let nodes = (0..6)
        .map(|id| {
            let longitude = [2.0, 2.0001, 2.0002][id as usize / 2];
            node(id, 48.00 + f64::from(id % 2) * 0.01, longitude)
        })
        .collect();
    let without_bicycles = TravelModes::matching(|mode| mode != TravelMode::Bicycle);
    let mut edges = bidi(0, 1, 1000.0, 1, WEST_SIDE);
    for (from, way_id, name, road_class, open_to) in [
        (2, 2, "Cycle Path", CYCLEWAY_CLASS, TravelModes::ALL),
        (4, 3, "Riverside Path", FOOTWAY_CLASS, without_bicycles),
    ] {
        let path = bidi(from, from + 1, 1000.0, way_id, name);
        edges.extend(path.into_iter().map(|edge| Edge {
            road_class,
            open_to,
            ..edge
        }));
    }
    Graph::build(nodes, edges)
}

#[tokio::test]
async fn a_trace_matches_only_the_roads_open_to_its_profile() {
    let state = AppState::new(
        street_beside_a_cycleway_and_a_footway(),
        SpeedProfile::car(),
    );
    for (profile, road) in [
        ("car", WEST_SIDE),
        ("pedestrian", "Riverside Path"),
        ("bicycle", "Cycle Path"),
    ] {
        let trace = json!({
            "trace": [trace_point(48.0020, 2.0002), trace_point(48.0050, 2.0002)],
            "profile": profile,
        });
        let (status, body) = post_match_to(state.clone(), trace).await;

        assert_eq!(status, StatusCode::OK);
        assert_eq!(road_names(&body), [road], "{profile}");
    }
}

#[tokio::test]
async fn match_rejects_empty_trace() {
    let (status, body) = post_match(json!({ "trace": [] })).await;

    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"], "trace must not be empty");
}

#[tokio::test]
async fn match_rejects_overlong_trace() {
    let trace = vec![trace_point(48.0050, 2.00000); 20_001];
    let (status, body) = post_match(json!({ "trace": trace })).await;

    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"], "trace has 20001 points, max 20000");
}

#[tokio::test]
async fn a_trace_away_from_every_road_is_refused() {
    let (status, body) = post_match(json!({ "trace": [trace_point(48.0050, 2.0050)] })).await;

    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        body["error"],
        "no point of the trace is within 50 m of a road of the loaded network"
    );
}
