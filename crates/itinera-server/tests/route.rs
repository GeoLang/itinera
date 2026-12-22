use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use itinera_core::ContractionHierarchy;
use itinera_graph::{
    Coord, DrivingConditions, Edge, Graph, Node, NodeId, SpeedProfile, TravelModes,
};
use itinera_server::{AppState, router};
use serde_json::{Value, json};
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
            driving_conditions: DrivingConditions::default(),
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

async fn post(state: AppState, uri: &str, body: Value) -> Value {
    let request = Request::builder()
        .method("POST")
        .uri(uri)
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .unwrap();
    let response = router(state).oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    serde_json::from_slice(&bytes).unwrap()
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

#[tokio::test]
async fn every_endpoint_starts_and_ends_at_the_closest_point_on_the_road() {
    let state = state_with_car_hierarchy();
    // 0.25 of the first road to 0.75 of the second, 1500 m at 50 km/h
    let expected_s = 108.0;

    for algorithm in ["astar", "dijkstra", "ch"] {
        let uri = format!("/route?from=48.001,2.0025&to=47.999,2.0175&algorithm={algorithm}");
        let (status, route) = get(state.clone(), &uri).await;

        assert_eq!(status, StatusCode::OK);
        assert!((route["duration_s"].as_f64().unwrap() - expected_s).abs() < 1e-6);
        assert!((route["distance_m"].as_f64().unwrap() - 1500.0).abs() < 1e-6);
        for snap in ["from_snap_distance_m", "to_snap_distance_m"] {
            assert!((route[snap].as_f64().unwrap() - 111.19).abs() < 0.01);
        }
        let geometry = route["geometry"].as_array().unwrap();
        assert_eq!(geometry.len(), 3);
        for (position, longitude) in geometry.iter().zip([2.0025, 2.01, 2.0175]) {
            assert_eq!(position[0].as_f64().unwrap(), 48.0);
            assert!((position[1].as_f64().unwrap() - longitude).abs() < 1e-9);
        }
        let steps = route["steps"].as_array().unwrap();
        assert_eq!(steps.len(), 2);
        for (step, position) in steps.iter().zip([&geometry[0], &geometry[2]]) {
            assert_eq!(&step["location"], position);
        }
    }

    let west = json!({ "lat": 48.001, "lon": 2.0025 });
    let east = json!({ "lat": 47.999, "lon": 2.0175 });
    let matrix = post(
        state.clone(),
        "/network/od-matrix",
        json!({ "origins": [west], "destinations": [east] }),
    )
    .await;
    let closest = post(
        state.clone(),
        "/network/closest-facility",
        json!({ "demand_points": [west], "facilities": [east] }),
    )
    .await;
    for entry in [&matrix["entries"][0], &closest["assignments"][0]] {
        assert!((entry["duration_s"].as_f64().unwrap() - expected_s).abs() < 1e-6);
    }

    // node 0 is 250 m away, node 1 is 750 m away, 18 s and 54 s
    for (max_seconds, reachable_nodes) in [(17, 0), (19, 1), (55, 2)] {
        let uri = format!("/isochrone?lat=48.001&lon=2.0025&max_seconds={max_seconds}");
        let (_, isochrone) = get(state.clone(), &uri).await;
        assert_eq!(isochrone["reachable_nodes"], reachable_nodes);
        assert!((isochrone["snap_distance_m"].as_f64().unwrap() - 111.19).abs() < 0.01);
    }
}

#[tokio::test]
async fn a_served_route_is_counted_in_the_metrics() {
    let route = "/route?from=48.0,2.00&to=48.0,2.02";
    let (status, _) = get(state_with_car_hierarchy(), route).await;
    assert_eq!(status, StatusCode::OK);

    let request = Request::builder()
        .uri("/metrics")
        .body(Body::empty())
        .unwrap();
    let response = router(state_with_car_hierarchy())
        .oneshot(request)
        .await
        .unwrap();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let metrics = String::from_utf8(bytes.to_vec()).unwrap();
    assert!(metrics.contains("itinera_route_requests"), "{metrics}");
}
