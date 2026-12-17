use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use itinera_core::ContractionHierarchy;
use itinera_graph::{Coord, Edge, Graph, Node, NodeId, SpeedProfile, TravelModes};
use itinera_server::{AppState, router};
use serde_json::Value;
use tower::ServiceExt;

const ROAD_LENGTH_M: f64 = 1000.0;

fn straight_road() -> Graph {
    let nodes = (0..3)
        .map(|id| Node {
            id: NodeId(id),
            coord: Coord::new(48.0, 2.0 + f64::from(id) * 0.01),
            osm_id: i64::from(id) + 1,
        })
        .collect();
    let edges = [(0, 1), (1, 2), (1, 0), (2, 1)]
        .map(|(from, to)| Edge {
            from: NodeId(from),
            to: NodeId(to),
            distance_m: ROAD_LENGTH_M,
            duration_s: 0.0,
            way_id: 1,
            road_class: 5,
            oneway: false,
            runs_against_way: from > to,
            open_to: TravelModes::ALL,
            name: None,
            geometry: Vec::new(),
        })
        .to_vec();
    Graph::build(nodes, edges)
}

fn state_with_car_hierarchy() -> AppState {
    let graph = straight_road();
    let hierarchy = ContractionHierarchy::build(&graph, &SpeedProfile::car());
    AppState::new(graph, SpeedProfile::car())
        .with_ch(hierarchy)
        .unwrap()
}

async fn get(state: AppState, uri: &str) -> (StatusCode, Value) {
    let request = Request::builder().uri(uri).body(Body::empty()).unwrap();
    let response = router(state).oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (status, serde_json::from_slice(&bytes).unwrap())
}

#[tokio::test]
async fn a_hierarchy_answers_only_for_the_profile_it_was_built_with() {
    let route = "/route?from=48.0,2.00&to=48.0,2.02&algorithm=ch";

    let (status, body) = get(state_with_car_hierarchy(), route).await;
    assert_eq!(status, StatusCode::OK);
    // 2000 m at 50 km/h
    assert_eq!(body["duration_s"].as_f64().unwrap(), 144.0);

    let (status, body) = get(
        state_with_car_hierarchy(),
        &format!("{route}&profile=pedestrian"),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let error = body["error"].as_str().unwrap();
    assert!(
        error.contains("Car") && error.contains("Pedestrian"),
        "{error}"
    );
}

#[test]
fn a_hierarchy_built_from_another_graph_is_refused() {
    let graph = straight_road();
    let hierarchy = ContractionHierarchy::build(&graph, &SpeedProfile::car());
    let mut renumbered = graph;
    renumbered.nodes[0].osm_id = 3;
    renumbered.nodes[2].osm_id = 1;

    let refused = AppState::new(renumbered, SpeedProfile::car()).with_ch(hierarchy);

    let error = refused.err().unwrap();
    assert!(error.contains("itinera preprocess"), "{error}");
}

#[tokio::test]
async fn a_route_and_an_isochrone_report_how_far_their_points_were_moved() {
    let state = AppState::new(straight_road(), SpeedProfile::car());

    let (_, route) = get(state.clone(), "/route?from=48.001,2.00&to=48.0,2.02").await;
    let (_, isochrone) = get(state, "/isochrone?lat=48.001&lon=2.00&max_seconds=60").await;

    // 0.001 degrees of latitude on a sphere of radius 6371 km
    let expected_m = 111.19;
    let route_from_m = route["from_snap_distance_m"].as_f64().unwrap();
    let isochrone_m = isochrone["snap_distance_m"].as_f64().unwrap();
    assert!((route_from_m - expected_m).abs() < 0.01, "{route_from_m}");
    assert!((isochrone_m - expected_m).abs() < 0.01, "{isochrone_m}");
    assert_eq!(route["to_snap_distance_m"].as_f64().unwrap(), 0.0);
}
