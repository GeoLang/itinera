//! HTTP tests for the network analysis endpoints.

use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use itinera_graph::turn::RestrictionType;
use itinera_graph::{
    Coord, DrivingConditions, Edge, Graph, Node, NodeId, SERVICE_CLASS, SpeedProfile, TravelModes,
    TurnRestriction,
};
use itinera_server::{AppState, router};
use serde_json::{Value, json};
use tower::ServiceExt;

fn node(id: u32, lat: f64, lon: f64) -> Node {
    Node {
        id: NodeId(id),
        coord: Coord::new(lat, lon),
        osm_id: i64::from(id) + 100,
    }
}

/// Bidirectional edge pair. road_class 5 is 50 km/h for the car profile,
/// so the travel time in seconds is `distance_m * 3.6 / 50`.
fn bidi(from: u32, to: u32, distance_m: f64, way_id: i64) -> Vec<Edge> {
    let edge = |from: u32, to: u32| Edge {
        from: NodeId(from),
        to: NodeId(to),
        distance_m,
        duration_s: 0.0,
        way_id,
        road_class: 5,
        driving_conditions: DrivingConditions::default(),
        oneway: false,
        runs_against_way: false,
        open_to: TravelModes::ALL,
        name: None,
        geometry: Vec::new(),
    };
    vec![edge(from, to), edge(to, from)]
}

/// Diamond graph. The 0-1-3 side costs 72 s per hop, the 0-2-3 side 216 s,
/// so every shortest path between 0 and 3 runs through node 1.
///
/// ```text
///   1 --- 3
///   |     |
///   0 --- 2
/// ```
fn diamond() -> Graph {
    let nodes = vec![
        node(0, 48.00, 2.00),
        node(1, 48.01, 2.00),
        node(2, 48.00, 2.01),
        node(3, 48.01, 2.01),
    ];
    let mut edges = bidi(0, 1, 1000.0, 1);
    edges.extend(bidi(1, 3, 1000.0, 2));
    edges.extend(bidi(0, 2, 3000.0, 3));
    edges.extend(bidi(2, 3, 3000.0, 4));
    Graph::build(nodes, edges)
}

/// Two disjoint pairs: {0, 1} near 48.0 and {2, 3} near 49.0.
fn two_components() -> Graph {
    let nodes = vec![
        node(0, 48.00, 2.00),
        node(1, 48.01, 2.00),
        node(2, 49.00, 3.00),
        node(3, 49.01, 3.00),
    ];
    let mut edges = bidi(0, 1, 1000.0, 1);
    edges.extend(bidi(2, 3, 1000.0, 2));
    Graph::build(nodes, edges)
}

async fn send(graph: Graph, request: Request<Body>) -> (StatusCode, Value) {
    let app = router(AppState::new(graph, SpeedProfile::car()));
    let response = app.oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let body = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).unwrap()
    };
    (status, body)
}

async fn post_json(graph: Graph, path: &str, body: Value) -> (StatusCode, Value) {
    let request = Request::builder()
        .method("POST")
        .uri(path)
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .unwrap();
    send(graph, request).await
}

async fn get_json(graph: Graph, uri: &str) -> (StatusCode, Value) {
    let request = Request::builder().uri(uri).body(Body::empty()).unwrap();
    send(graph, request).await
}

fn point(lat: f64, lon: f64) -> Value {
    json!({ "lat": lat, "lon": lon })
}

#[tokio::test]
async fn od_matrix_returns_travel_time_per_pair() {
    let (status, body) = post_json(
        diamond(),
        "/network/od-matrix",
        json!({
            "origins": [point(48.00, 2.00)],
            "destinations": [point(48.01, 2.00), point(48.01, 2.01)],
        }),
    )
    .await;

    assert_eq!(status, StatusCode::OK);
    let entries = body["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 2);

    assert_eq!(entries[0]["origin_index"], 0);
    assert_eq!(entries[0]["destination_index"], 0);
    assert_eq!(entries[0]["duration_s"].as_f64().unwrap(), 72.0);

    // 0 -> 3 goes through node 1, two hops of 72 s
    assert_eq!(entries[1]["destination_index"], 1);
    assert_eq!(entries[1]["duration_s"].as_f64().unwrap(), 144.0);
}

#[tokio::test]
async fn od_matrix_has_an_entry_for_every_point_when_two_snap_to_one_junction() {
    let (status, body) = post_json(
        diamond(),
        "/network/od-matrix",
        json!({
            "origins": [point(48.00, 2.00), point(47.9999, 2.00)],
            "destinations": [point(48.01, 2.00), point(48.0101, 2.00)],
        }),
    )
    .await;

    assert_eq!(status, StatusCode::OK);
    let entries: Vec<(u64, u64, f64)> = body["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| {
            (
                entry["origin_index"].as_u64().unwrap(),
                entry["destination_index"].as_u64().unwrap(),
                entry["duration_s"].as_f64().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        entries,
        [(0, 0, 72.0), (0, 1, 72.0), (1, 0, 72.0), (1, 1, 72.0)]
    );
}

#[tokio::test]
async fn od_matrix_times_obey_turn_bans() {
    let mut graph = diamond();
    graph.add_restriction(TurnRestriction {
        via_node: NodeId(1),
        from_way: 1,
        to_way: 2,
        restriction_type: RestrictionType::No,
        is_straight_on: false,
        applies_to: TravelModes::ALL,
    });

    let (_, body) = post_json(
        graph,
        "/network/od-matrix",
        json!({
            "origins": [point(48.00, 2.00)],
            "destinations": [point(48.01, 2.00), point(48.01, 2.01)],
        }),
    )
    .await;

    // the turn at node 1 is banned, so node 3 is reached through node 2, two hops of 216 s
    assert_eq!(body["entries"][0]["duration_s"].as_f64().unwrap(), 72.0);
    assert_eq!(body["entries"][1]["duration_s"].as_f64().unwrap(), 432.0);
}

#[tokio::test]
async fn od_matrix_rejects_too_many_pairs() {
    let origins = vec![point(48.00, 2.00); 60];
    let destinations = vec![point(48.01, 2.01); 60];
    let (status, body) = post_json(
        diamond(),
        "/network/od-matrix",
        json!({ "origins": origins, "destinations": destinations }),
    )
    .await;

    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"], "3600 pairs requested, max 2500");
}

#[tokio::test]
async fn od_matrix_rejects_empty_origins() {
    let (status, body) = post_json(
        diamond(),
        "/network/od-matrix",
        json!({ "origins": [], "destinations": [point(48.01, 2.00)] }),
    )
    .await;

    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"], "origins must not be empty");
}

#[tokio::test]
async fn od_matrix_rejects_unknown_profile() {
    let (status, body) = post_json(
        diamond(),
        "/network/od-matrix",
        json!({
            "origins": [point(48.00, 2.00)],
            "destinations": [point(48.01, 2.00)],
            "profile": "hovercraft",
        }),
    )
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
async fn closest_facility_picks_the_cheapest_facility() {
    let (status, body) = post_json(
        diamond(),
        "/network/closest-facility",
        json!({
            "demand_points": [point(48.00, 2.00)],
            "facilities": [point(48.01, 2.01), point(48.01, 2.00)],
        }),
    )
    .await;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["unreachable"], 0);
    let assignments = body["assignments"].as_array().unwrap();
    assert_eq!(assignments.len(), 1);
    assert_eq!(assignments[0]["demand_index"], 0);
    // node 1 at 72 s beats node 3 at 144 s
    assert_eq!(assignments[0]["facility_index"], 1);
    assert_eq!(assignments[0]["duration_s"].as_f64().unwrap(), 72.0);
}

#[tokio::test]
async fn closest_facility_assigns_every_demand_point_when_two_snap_to_one_junction() {
    let (status, body) = post_json(
        diamond(),
        "/network/closest-facility",
        json!({
            "demand_points": [point(48.00, 2.00), point(47.9999, 2.00)],
            "facilities": [point(48.01, 2.01), point(48.01, 2.00)],
        }),
    )
    .await;

    assert_eq!(status, StatusCode::OK);
    let assignments = body["assignments"].as_array().unwrap();
    assert_eq!(assignments.len(), 2);
    for (demand_index, assignment) in assignments.iter().enumerate() {
        assert_eq!(assignment["demand_index"], demand_index);
        assert_eq!(assignment["facility_index"], 1);
    }
}

#[tokio::test]
async fn closest_facility_counts_unreachable_demand() {
    let (status, body) = post_json(
        two_components(),
        "/network/closest-facility",
        json!({
            "demand_points": [point(49.00, 3.00)],
            "facilities": [point(48.00, 2.00)],
        }),
    )
    .await;

    assert_eq!(status, StatusCode::OK);
    assert!(body["assignments"].as_array().unwrap().is_empty());
    assert_eq!(body["unreachable"], 1);
}

#[tokio::test]
async fn every_endpoint_refuses_a_coordinate_that_is_not_on_earth() {
    for (lat, lon, value) in [
        (1e308, 2.0, "latitude"),
        (-90.001, 2.0, "latitude"),
        (48.0, 180.001, "longitude"),
    ] {
        let on_road = point(48.0, 2.0);
        let not_on_earth = point(lat, lon);
        let stop = |lat: f64, lon: f64| json!({ "id": "a", "lat": lat, "lng": lon });
        for (path, body) in [
            ("/match", json!({ "trace": [on_road, not_on_earth] })),
            (
                "/delivery/optimize",
                json!({ "depot": stop(lat, lon), "stops": [stop(48.0, 2.0)] }),
            ),
            (
                "/delivery/optimize",
                json!({
                    "depot": stop(48.0, 2.0),
                    "stops": [stop(lat, lon), stop(-lat, lon)],
                }),
            ),
            (
                "/network/od-matrix",
                json!({ "origins": [on_road], "destinations": [not_on_earth] }),
            ),
            (
                "/network/closest-facility",
                json!({ "demand_points": [not_on_earth], "facilities": [on_road] }),
            ),
        ] {
            let (status, answer) = post_json(diamond(), path, body).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{path}");
            let error = answer["error"].as_str().unwrap();
            assert!(error.contains(value), "{path}: {error}");
        }
    }

    for lat in ["1e308", "NaN", "inf"] {
        for uri in [
            format!("/nearest?lat={lat}&lon=2.0"),
            format!("/isochrone?lat={lat}&lon=2.0&max_seconds=60"),
            format!("/route?from={lat},2.0&to=48.0,2.0"),
        ] {
            let request = Request::builder().uri(&uri).body(Body::empty()).unwrap();
            let (status, answer) = send(diamond(), request).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{uri}");
            let error = answer["error"].as_str().unwrap();
            assert!(error.contains("latitude"), "{uri}: {error}");
        }
    }
}

#[tokio::test]
async fn cut_off_roads_are_the_parts_outside_the_longest_one() {
    let Graph { nodes, edges, .. } = two_components();
    let mut edges = edges;
    edges.push(Edge {
        name: Some("Island Road".to_string()),
        way_id: 3,
        distance_m: 400.0,
        ..edges[0].clone()
    });
    let mut nodes = nodes;
    nodes.extend([node(4, 48.5, 2.5), node(5, 48.51, 2.5)]);
    edges.extend(bidi(4, 5, 50.0, 4).into_iter().map(|edge| Edge {
        road_class: SERVICE_CLASS,
        ..edge
    }));

    let (status, body) = get_json(
        Graph::build(nodes, edges),
        "/network/cut-off-roads?profile=car",
    )
    .await;

    assert_eq!(status, StatusCode::OK);
    // the pair near 48.0 has 1000 m and the second road of 400 m
    assert_eq!(
        body,
        json!({
            "main_part_m": 1400.0,
            "part_count": 1,
            "service_only_part_count": 1,
            "cut_off_m": 1000.0,
            "parts": [{
                "junctions": 2,
                "distance_m": 1000.0,
                "longest_named_road": null,
                "lines": [[[49.0, 3.0], [49.01, 3.0]]],
            }],
        })
    );
}

#[tokio::test]
async fn the_busiest_roads_have_the_most_trips_and_their_line() {
    let (status, body) = get_json(diamond(), "/network/busiest-roads").await;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["junctions"], 4);
    assert_eq!(body["sampled_starts"], 4);
    let roads = body["roads"].as_array().unwrap();
    assert_eq!(roads.len(), 4);
    // 0-1 has the trips 0-1 and 0-3 and half of 1-2, each both ways, 5 of 12
    for road in &roads[..2] {
        assert!((road["share_of_trips"].as_f64().unwrap() - 5.0 / 12.0).abs() < 1e-12);
        assert_eq!(road["distance_m"], 1000.0);
        assert_eq!(road["road_class"], "tertiary");
    }
    assert_eq!(roads[0]["line"], json!([[48.0, 2.0], [48.01, 2.0]]));
}

#[tokio::test]
async fn the_answer_of_one_mode_is_not_given_for_another() {
    let Graph { nodes, edges, .. } = two_components();
    let edges = edges
        .into_iter()
        .map(|edge| Edge {
            road_class: if edge.way_id == 2 { 10 } else { 5 },
            ..edge
        })
        .collect();
    let app = router(AppState::new(
        Graph::build(nodes, edges),
        SpeedProfile::car(),
    ));

    for (profile, part_count) in [("car", 0), ("pedestrian", 1), ("car", 0)] {
        let request = Request::builder()
            .uri(format!("/network/cut-off-roads?profile={profile}"))
            .body(Body::empty())
            .unwrap();
        let response = app.clone().oneshot(request).await.unwrap();
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        let body: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(body["part_count"], part_count, "{profile}");
    }
}

fn delivery_stop(id: &str, lat: f64, lon: f64) -> Value {
    json!({ "id": id, "lat": lat, "lng": lon })
}

#[tokio::test]
async fn stops_are_ordered_by_road_time_with_the_road_line() {
    let depot = json!({ "lat": 48.00, "lng": 2.00 });
    let stops = [
        delivery_stop("near by road only", 48.01, 2.01),
        delivery_stop("near in a straight line", 48.00, 2.01),
    ];

    let (status, body) = post_json(
        diamond(),
        "/delivery/optimize",
        json!({ "depot": depot, "stops": stops, "return_to_depot": false }),
    )
    .await;

    assert_eq!(status, StatusCode::OK);
    // 0-1-3 takes 144 s and 3-2 takes 216 s, 0-2 first takes 432 s
    let ids: Vec<&str> = body["ordered_stops"]
        .as_array()
        .unwrap()
        .iter()
        .map(|stop| stop["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, ["near by road only", "near in a straight line"]);
    assert_eq!(body["total_distance_m"], 5000.0);
    assert_eq!(body["estimated_duration_s"], 360.0);
    assert_eq!(
        body["geometry"],
        json!([[48.0, 2.0], [48.01, 2.0], [48.01, 2.01], [48.0, 2.01]])
    );
}

#[tokio::test]
async fn a_stop_beside_a_cut_off_road_is_reached_from_the_main_network() {
    let Graph {
        mut nodes,
        mut edges,
        ..
    } = diamond();
    // a driveway of 100 m, 15 m from the road between 0 and 1
    nodes.extend([node(4, 48.004, 2.0002), node(5, 48.005, 2.0002)]);
    edges.extend(bidi(4, 5, 100.0, 9));

    let (status, body) = post_json(
        Graph::build(nodes, edges),
        "/delivery/optimize",
        json!({
            "depot": { "lat": 48.00, "lng": 2.00 },
            "stops": [delivery_stop("a", 48.005, 2.0002)],
            "return_to_depot": false,
        }),
    )
    .await;

    assert_eq!(status, StatusCode::OK, "{body}");
    assert!((body["total_distance_m"].as_f64().unwrap() - 500.0).abs() < 0.1);
}

#[tokio::test]
async fn a_stop_far_from_the_main_network_is_refused_by_its_number() {
    let (status, body) = post_json(
        diamond(),
        "/delivery/optimize",
        json!({
            "depot": { "lat": 48.00, "lng": 2.00 },
            "stops": [delivery_stop("a", 48.01, 2.00), delivery_stop("b", 48.005, 1.99)],
        }),
    )
    .await;

    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        body["error"],
        "stop 2 is 744 m from the closest road of the network, max 500"
    );
}

#[tokio::test]
async fn a_stop_behind_banned_turns_is_refused_by_its_number() {
    let Graph {
        mut nodes,
        mut edges,
        ..
    } = diamond();
    nodes.push(node(4, 48.02, 2.00));
    edges.extend(bidi(1, 4, 1000.0, 9));
    let mut graph = Graph::build(nodes, edges);
    // 4 is reached only from 1, after one of these two roads
    for from_way in [1, 2] {
        graph.add_restriction(TurnRestriction {
            via_node: NodeId(1),
            from_way,
            to_way: 9,
            restriction_type: RestrictionType::No,
            is_straight_on: false,
            applies_to: TravelModes::ALL,
        });
    }

    let (status, body) = post_json(
        graph,
        "/delivery/optimize",
        json!({
            "depot": { "lat": 48.00, "lng": 2.00 },
            "stops": [delivery_stop("a", 48.00, 2.01), delivery_stop("b", 48.02, 2.00)],
        }),
    )
    .await;

    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        body["error"],
        "no road joins stop 2 with the other places in both directions"
    );
}

#[tokio::test]
async fn more_than_100_stops_are_refused() {
    let stops = vec![delivery_stop("a", 48.01, 2.00); 101];
    let (status, body) = post_json(
        diamond(),
        "/delivery/optimize",
        json!({ "depot": { "lat": 48.00, "lng": 2.00 }, "stops": stops }),
    )
    .await;

    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"], "101 stops requested, max 100");
}

fn street_grid(side: u32) -> Graph {
    let id = |row: u32, column: u32| row * side + column;
    let mut nodes = Vec::new();
    let mut edges = Vec::new();
    for row in 0..side {
        for column in 0..side {
            nodes.push(node(
                id(row, column),
                48.0 + f64::from(row) * 0.001,
                2.0 + f64::from(column) * 0.001,
            ));
            let way_id = i64::from(id(row, column)) * 2;
            if column + 1 < side {
                edges.extend(bidi(
                    id(row, column),
                    id(row, column + 1),
                    100.0,
                    way_id + 1,
                ));
            }
            if row + 1 < side {
                edges.extend(bidi(
                    id(row, column),
                    id(row + 1, column),
                    100.0,
                    way_id + 2,
                ));
            }
        }
    }
    Graph::build(nodes, edges)
}

#[tokio::test]
async fn health_answers_while_the_busiest_roads_are_computed() {
    // tokio tests run on one thread, so work done on it delays every other request
    let app = router(AppState::new(street_grid(40), SpeedProfile::car()));
    let finished = std::sync::Mutex::new(Vec::new());

    let busiest_roads = async {
        let request = Request::builder()
            .uri("/network/busiest-roads")
            .body(Body::empty())
            .unwrap();
        let response = app.clone().oneshot(request).await.unwrap();
        finished.lock().unwrap().push("busiest roads");
        response.status()
    };
    let health = async {
        let request = Request::builder()
            .uri("/health")
            .body(Body::empty())
            .unwrap();
        let response = app.clone().oneshot(request).await.unwrap();
        finished.lock().unwrap().push("health");
        response.status()
    };

    let mut busiest_roads = std::pin::pin!(busiest_roads);
    // started first, so it reaches its computation before the health request is sent
    assert!(
        std::future::poll_fn(|context| {
            std::task::Poll::Ready(busiest_roads.as_mut().poll(context).is_pending())
        })
        .await
    );
    assert_eq!(health.await, StatusCode::OK);
    assert_eq!(busiest_roads.await, StatusCode::OK);
    assert_eq!(*finished.lock().unwrap(), ["health", "busiest roads"]);
}
