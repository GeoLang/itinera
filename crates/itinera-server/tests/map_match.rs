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

#[tokio::test]
async fn trace_along_one_side_matches_that_road() {
    let (status, body) = post_match(json!({
        "trace": [
            trace_point(48.0020, 2.00001),
            trace_point(48.0050, 2.00000),
            trace_point(48.0080, 2.00002),
        ],
    }))
    .await;

    assert_eq!(status, StatusCode::OK);
    assert!(body["confidence"].as_f64().unwrap() > 0.0);
    assert!(body["matched_route"].as_array().unwrap().len() >= 2);

    let names: Vec<&str> = body["matched_points"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["road_name"].as_str().unwrap())
        .collect();
    assert_eq!(names, vec![WEST_SIDE, WEST_SIDE, WEST_SIDE]);

    let roads = body["road_segments"].as_array().unwrap();
    assert_eq!(roads.len(), 1);
    assert_eq!(roads[0]["road_name"], WEST_SIDE);
    assert_eq!(roads[0]["road_class"], "tertiary");
    // cars average 85 % of a 40 km/h limit
    assert!((roads[0]["speed_kmh"].as_f64().unwrap() - 34.0).abs() < 1e-9);
    assert!(body["total_distance_m"].as_f64().unwrap() > 0.0);
}

#[tokio::test]
async fn a_car_trace_beside_a_footway_matches_the_road() {
    let Graph {
        mut nodes,
        mut edges,
        ..
    } = diamond();
    nodes.extend([node(4, 48.00, 2.0001), node(5, 48.01, 2.0001)]);
    edges.extend(
        bidi(4, 5, 1000.0, 5, "Riverside Path")
            .into_iter()
            .map(|edge| Edge {
                road_class: FOOTWAY_CLASS,
                ..edge
            }),
    );

    let (status, body) = post_match_on(
        Graph::build(nodes, edges),
        json!({ "trace": [trace_point(48.0020, 2.0001), trace_point(48.0050, 2.0001)] }),
    )
    .await;

    assert_eq!(status, StatusCode::OK);
    for point in body["matched_points"].as_array().unwrap() {
        assert_eq!(point["road_name"], WEST_SIDE);
    }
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
    let expected = [
        ("driving", WEST_SIDE, 34.0),
        ("walking", "Riverside Path", 5.0),
        ("cycling", "Cycle Path", 15.0),
    ];
    for server_profile in [SpeedProfile::car(), SpeedProfile::pedestrian()] {
        let state = AppState::new(street_beside_a_cycleway_and_a_footway(), server_profile);
        for (profile, road, speed_kmh) in expected {
            let trace = json!({
                "trace": [trace_point(48.0020, 2.0002), trace_point(48.0050, 2.0002)],
                "profile": profile,
            });
            let (status, body) = post_match_to(state.clone(), trace).await;

            assert_eq!(status, StatusCode::OK);
            for point in body["matched_points"].as_array().unwrap() {
                assert_eq!(point["road_name"], road, "{profile}");
            }
            let matched_speed = body["road_segments"][0]["speed_kmh"].as_f64().unwrap();
            assert!((matched_speed - speed_kmh).abs() < 1e-9, "{matched_speed}");
        }
    }
}

#[tokio::test]
async fn a_one_way_road_driven_against_its_drawn_direction_is_matched() {
    let Graph { nodes, edges, .. } = diamond();
    let walkers_only = TravelModes::matching(|mode| mode == TravelMode::Pedestrian);
    let edges = edges
        .into_iter()
        .map(|edge| Edge {
            oneway: true,
            open_to: if edge.runs_against_way {
                TravelModes::ALL
            } else {
                walkers_only
            },
            ..edge
        })
        .collect();

    let (_, body) = post_match_on(
        Graph::build(nodes, edges),
        json!({ "trace": [trace_point(48.0050, 2.0), trace_point(48.0020, 2.0)] }),
    )
    .await;

    assert_eq!(body["matched_points"][0]["road_name"], WEST_SIDE);
    assert_eq!(body["road_segments"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn match_rejects_empty_trace() {
    let (status, body) = post_match(json!({ "trace": [] })).await;

    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"], "trace must not be empty");
}

#[tokio::test]
async fn match_rejects_overlong_trace() {
    let trace = vec![trace_point(48.0050, 2.00000); 1001];
    let (status, body) = post_match(json!({ "trace": trace })).await;

    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"], "trace has 1001 points, max 1000");
}

#[tokio::test]
async fn match_rejects_unknown_profile() {
    let (status, body) = post_match(json!({
        "trace": [trace_point(48.0050, 2.00000)],
        "profile": "hovercraft",
    }))
    .await;

    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(
        body["error"]
            .as_str()
            .unwrap()
            .starts_with("unknown profile 'hovercraft'")
    );
}

#[tokio::test]
async fn match_rejects_a_search_radius_outside_the_allowed_range() {
    let (status, body) = post_match(json!({
        "trace": [trace_point(48.0050, 2.00000)],
        "search_radius_m": 5000.0,
    }))
    .await;

    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        body["error"],
        "search_radius_m must be greater than 0 and at most 1000"
    );
}
