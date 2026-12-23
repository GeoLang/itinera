#[path = "../../itinera-transit/tests/fixture/mod.rs"]
mod fixture;
mod live;

use std::path::Path;
use std::sync::LazyLock;
use std::time::Duration;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use fixture::{FeedText, at, straight_road};
use http_body_util::BodyExt;
use itinera_graph::SpeedProfile;
use itinera_server::{AppState, router};
use serde_json::{Value, json};
use tower::ServiceExt;

fn state() -> AppState {
    AppState::new(straight_road(), SpeedProfile::car())
}

async fn get(state: &AppState, uri: &str) -> (StatusCode, Value) {
    let request = Request::builder().uri(uri).body(Body::empty()).unwrap();
    let response = router(state.clone()).oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let text = String::from_utf8(bytes.to_vec()).unwrap();
    let body = serde_json::from_str(&text).unwrap_or(Value::String(text));
    (status, body)
}

const CHECK_EVERY: Duration = Duration::from_millis(20);

async fn state_with_feeds(directory: &Path) -> AppState {
    let state = state()
        .with_feeds_loading_from(directory, CHECK_EVERY)
        .unwrap();
    while get(&state, "/transit/feeds").await.0 == StatusCode::SERVICE_UNAVAILABLE {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    state
}

static NOTHING_KNOWN: LazyLock<Value> = LazyLock::new(|| {
    json!({
        "trips_without_information": 8, "stops_without_information": 5,
        "entrances_without_information": 0, "accessible_stops_without_step_free_way": 0
    })
});

fn plan_uri(from_m: f64, to_m: f64, rest: &str) -> String {
    let (from, to) = (at(from_m, 0.0), at(to_m, 0.0));
    format!(
        "/transit/plan?from={},{:.12}&to={},{:.12}{rest}",
        from.lat, from.lon, to.lat, to.lon
    )
}

#[tokio::test]
async fn a_plan_has_timed_legs_with_the_route_and_the_line() {
    let directory = tempfile::tempdir().unwrap();
    FeedText::standard().write_zip(directory.path(), "equator.zip");
    let state = state_with_feeds(directory.path()).await;

    let uri = plan_uri(0.0, 15_000.0, "&departure=2026-12-22T07:55");
    let (status, body) = get(&state, &uri).await;

    assert_eq!(status, StatusCode::OK, "{body}");
    let journey = &body["journeys"][0];
    assert_eq!(journey["departure"], "2026-12-22T08:00:00-05:00");
    assert_eq!(journey["arrival"], "2026-12-22T08:34:00-05:00");
    assert_eq!(journey["duration_s"], 2040);
    assert_eq!(journey["rides"], 2);
    assert_eq!(journey["walk_s"], 180);
    let ride = &journey["legs"][0];
    assert_eq!(ride["kind"], "ride");
    assert_eq!(
        ride["route"],
        json!({
            "short_name": "1", "long_name": "West", "type": 3,
            "color": "DA251D", "agency": "Equator Transit"
        })
    );
    assert_eq!(ride["headsign"], "Route 1 headsign");
    assert_eq!(ride["headway_s"], Value::Null);
    assert_eq!(ride["live"], false);
    assert_eq!(ride["alerts"], json!([]));
    assert_eq!(ride["from"]["name"], "A Street");
    assert_eq!(ride["from"]["pickup_type"], 0);
    assert_eq!(ride["to"]["drop_off_type"], 0);
    assert_eq!(ride["stops_between"][0]["name"], "B Street");
    assert_eq!(
        ride["stops_between"][0]["arrival"],
        "2026-12-22T08:10:00-05:00"
    );
    assert_eq!(ride["geometry"].as_array().unwrap().len(), 3);
    let walk = &journey["legs"][1];
    assert_eq!(walk["kind"], "walk");
    assert_eq!(walk["from"]["name"], "C Street");
    assert!((walk["distance_m"].as_f64().unwrap() - 250.0).abs() < 0.01);
    assert_eq!(walk["steps"][0]["maneuver"], "Depart");
    assert_eq!(body["journeys"][1]["rides"], 1);

    let (_, feeds) = get(&state, "/transit/feeds").await;
    assert_eq!(
        feeds,
        json!({
            "timezone": "America/Toronto",
            "load_error": null,
            "feeds": [{
                "file": "equator.zip", "publisher": "Equator Transit", "version": "v1",
                "agencies": ["Equator Transit"],
                "service_start": "2026-12-20", "service_end": "2027-01-02",
                "stops": 5, "routes": 3, "trips": 8,
                "skipped_rows": {
                    "trip_under_two_stops": 0, "pickup_window": 0, "route_or_trip_transfer": 0
                },
                "stops_outside_road_network": 0,
                "left_out_for_wheelchair": NOTHING_KNOWN.clone()
            }]
        })
    );
}

#[tokio::test]
async fn requests_that_cannot_be_planned_have_their_reason() {
    let directory = tempfile::tempdir().unwrap();
    FeedText::standard().write_zip(directory.path(), "equator.zip");
    let state = state_with_feeds(directory.path()).await;

    let cases = [
        ("", StatusCode::BAD_REQUEST, "departure"),
        (
            "&departure=2026-12-22T07:55-05:00",
            StatusCode::BAD_REQUEST,
            "offset",
        ),
        (
            "&departure=2027-02-01T07:55",
            StatusCode::BAD_REQUEST,
            "2027-01-02",
        ),
        (
            "&departure=2026-12-22T07:55&arrival=2026-12-22T08:35",
            StatusCode::BAD_REQUEST,
            "not both",
        ),
        (
            "&arrival=2026-12-22T08:35&window_minutes=30",
            StatusCode::BAD_REQUEST,
            "window_minutes needs departure",
        ),
        (
            "&departure=2026-12-22T07:55&window_minutes=121",
            StatusCode::BAD_REQUEST,
            "120",
        ),
        (
            "&departure=2026-12-22T07:55&max_walk_s=1801",
            StatusCode::BAD_REQUEST,
            "1800",
        ),
        (
            "&departure=2026-12-25T23:55",
            StatusCode::NOT_FOUND,
            "no trip",
        ),
        (
            "&departure=2026-12-22T07:00&window_minutes=30",
            StatusCode::NOT_FOUND,
            "30 minutes after the departure",
        ),
        (
            "&arrival=2026-12-21T07:55",
            StatusCode::NOT_FOUND,
            "24 hours before the arrival",
        ),
    ];
    for (rest, expected_status, expected_text) in cases {
        let (status, body) = get(&state, &plan_uri(0.0, 15_000.0, rest)).await;
        assert_eq!(status, expected_status, "{body}");
        assert!(body.to_string().contains(expected_text), "{body}");
    }
    let far_away = "/transit/plan?from=45,45&to=0,0&departure=2026-12-22T07:55";
    let (status, body) = get(&state, far_away).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(body.to_string().contains("outside the loaded road network"));
}

#[tokio::test]
async fn without_a_feed_there_are_no_feeds_and_no_plans() {
    let (status, feeds) = get(&state(), "/transit/feeds").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        feeds,
        json!({"timezone": null, "load_error": null, "feeds": []})
    );

    let uri = plan_uri(0.0, 15_000.0, "&departure=2026-12-22T07:55");
    let (status, body) = get(&state(), &uri).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(body["error"].as_str().unwrap().contains("no transit feed"));

    let uri = "/transit/isochrone?lat=0&lon=0&departure=2026-12-22T08:00&max_seconds=600";
    let (status, body) = get(&state(), uri).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(body["error"].as_str().unwrap().contains("no transit feed"));
}

#[tokio::test]
async fn a_feed_that_does_not_load_is_reported() {
    let directory = tempfile::tempdir().unwrap();
    let mut feed = FeedText::standard();
    feed.remove("trips.txt");
    feed.write_zip(directory.path(), "broken.zip");
    let state = state_with_feeds(directory.path()).await;

    let (_, feeds) = get(&state, "/transit/feeds").await;
    assert_eq!(feeds["load_error"], "broken.zip: trips.txt is missing");

    let uri = plan_uri(0.0, 15_000.0, "&departure=2026-12-22T07:55");
    let (status, body) = get(&state, &uri).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert!(body.to_string().contains("trips.txt"));
}

#[test]
fn a_feed_directory_without_a_zip_is_refused() {
    let directory = tempfile::tempdir().unwrap();
    let empty = state().with_feeds_loading_from(directory.path(), CHECK_EVERY);
    assert!(empty.err().unwrap().contains("no .zip feed"));

    let missing = state().with_feeds_loading_from(&directory.path().join("gone"), CHECK_EVERY);
    assert!(missing.err().unwrap().contains("gone"));
}

#[tokio::test]
async fn a_window_and_an_arrival_time_are_read_from_the_query() {
    let directory = tempfile::tempdir().unwrap();
    FeedText::standard().write_zip(directory.path(), "equator.zip");
    let state = state_with_feeds(directory.path()).await;
    let departures = async |to_m: f64, rest: &str| {
        let (status, body) = get(&state, &plan_uri(0.0, to_m, rest)).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let journeys = body["journeys"].as_array().unwrap().clone();
        journeys
            .iter()
            .map(|journey| journey["departure"].as_str().unwrap()[11..16].to_string())
            .collect::<Vec<_>>()
    };

    let window = departures(10_000.0, "&departure=2026-12-22T07:55&window_minutes=30").await;
    assert_eq!(window, ["08:00", "08:10", "08:20"]);
    let by_arrival = departures(15_000.0, "&arrival=2026-12-22T08:35").await;
    assert_eq!(by_arrival, ["08:00"]);
}

#[tokio::test]
async fn an_isochrone_is_a_list_of_polygons_with_closed_lat_lon_rings() {
    let directory = tempfile::tempdir().unwrap();
    FeedText::standard().write_zip(directory.path(), "equator.zip");
    let state = state_with_feeds(directory.path()).await;
    let uri = |rest: &str| format!("/transit/isochrone?lat=0&lon=0{rest}");

    let (status, body) = get(
        &state,
        &uri("&departure=2026-12-22T08:00&max_seconds=1201&max_walk_s=400"),
    )
    .await;

    assert_eq!(status, StatusCode::OK, "{body}");
    // the bus reaches B at 08:10 and C at 08:20, and 400 s of walking are 556 m
    assert_eq!(body["reachable_stops"], 2);
    assert_eq!(body["reachable_nodes"], 6);
    let areas = body["areas"].as_array().unwrap();
    assert_eq!(areas.len(), 3);
    for area in areas {
        assert_eq!(area.as_array().unwrap().len(), 1);
        let ring = area[0].as_array().unwrap();
        assert_eq!(ring.first(), ring.last());
        // 50 m around a road on the equator
        assert!(
            ring.iter()
                .all(|point| point[0].as_f64().unwrap().abs() < 0.000_46)
        );
    }

    for (rest, expected_text) in [
        (
            "&departure=2026-12-22T08:00&max_seconds=7201",
            "from 1 to 7200",
        ),
        (
            "&departure=2026-12-22T08:00&max_seconds=600&max_walk_s=1801",
            "1800",
        ),
        ("&departure=2027-02-01T08:00&max_seconds=600", "2027-01-02"),
        ("&departure=08:00&max_seconds=600", "invalid time"),
    ] {
        let (status, body) = get(&state, &uri(rest)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert!(body.to_string().contains(expected_text), "{body}");
    }
}

async fn feeds_when(state: &AppState, is_expected: impl Fn(&Value) -> bool) -> Value {
    loop {
        let (_, feeds) = get(state, "/transit/feeds").await;
        if is_expected(&feeds) {
            return feeds;
        }
        tokio::time::sleep(CHECK_EVERY).await;
    }
}

#[tokio::test]
async fn a_new_zip_replaces_the_feed_and_a_broken_one_does_not() {
    let directory = tempfile::tempdir().unwrap();
    let elsewhere = tempfile::tempdir().unwrap();
    let served = FeedText::standard().write_zip(directory.path(), "equator.zip");
    let state = state_with_feeds(directory.path()).await;
    let uri = plan_uri(0.0, 10_000.0, "&departure=2026-12-22T07:55");
    let first_departure = async || {
        let (status, body) = get(&state, &uri).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        body["journeys"][0]["departure"].clone()
    };
    assert_eq!(first_departure().await, "2026-12-22T08:00:00-05:00");

    let mut next = FeedText::standard();
    next.set(
        "feed_info.txt",
        "feed_publisher_name,feed_publisher_url,feed_lang,feed_version
Equator Transit,https://example.com,en,v2",
    );
    next.add_trip("1", &[("A", "07:56:00"), ("C", "08:16:00")]);
    std::fs::rename(next.write_zip(elsewhere.path(), "next.zip"), &served).unwrap();
    let feeds = feeds_when(&state, |feeds| feeds["feeds"][0]["version"] == "v2").await;
    assert_eq!(feeds["load_error"], Value::Null);
    assert_eq!(first_departure().await, "2026-12-22T07:56:00-05:00");

    let mut broken = FeedText::standard();
    broken.remove("trips.txt");
    std::fs::rename(broken.write_zip(elsewhere.path(), "broken.zip"), &served).unwrap();
    let feeds = feeds_when(&state, |feeds| feeds["load_error"] != Value::Null).await;
    assert_eq!(feeds["load_error"], "equator.zip: trips.txt is missing");
    assert_eq!(feeds["feeds"][0]["version"], "v2");
    assert_eq!(first_departure().await, "2026-12-22T07:56:00-05:00");

    std::fs::remove_file(&served).unwrap();
    feeds_when(&state, |feeds| {
        feeds["load_error"].to_string().contains("no .zip feed")
    })
    .await;
    assert_eq!(first_departure().await, "2026-12-22T07:56:00-05:00");

    FeedText::standard().write_zip(directory.path(), "equator.zip");
    let feeds = feeds_when(&state, |feeds| feeds["feeds"][0]["version"] == "v1").await;
    assert_eq!(feeds["load_error"], Value::Null);
}

#[tokio::test]
async fn a_wheelchair_answer_has_the_counts_of_what_is_left_out() {
    let directory = tempfile::tempdir().unwrap();
    FeedText::standard().write_zip(directory.path(), "equator.zip");
    let state = state_with_feeds(directory.path()).await;
    let plan = async |to_m: f64, wheelchair: &str| {
        let rest = format!("&departure=2026-12-22T08:00{wheelchair}");
        get(&state, &plan_uri(0.0, to_m, &rest)).await
    };

    let (status, body) = plan(15_000.0, "&wheelchair=true").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(body.to_string().contains("for 8 trips, 5 stops"), "{body}");
    let (status, body) = plan(1_000.0, "&wheelchair=true").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["journeys"][0]["rides"], 0);
    assert_eq!(body["left_out_for_wheelchair"], *NOTHING_KNOWN);
    for not_asked in ["", "&wheelchair=false"] {
        let (status, body) = plan(15_000.0, not_asked).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body.get("left_out_for_wheelchair"), None);
    }

    let uri = "/transit/isochrone?lat=0&lon=0&departure=2026-12-22T08:00&max_seconds=1800";
    let (_, on_foot) = get(&state, uri).await;
    assert_eq!(on_foot["reachable_stops"], 2);
    assert_eq!(on_foot.get("left_out_for_wheelchair"), None);
    let (_, in_wheelchair) = get(&state, &format!("{uri}&wheelchair=true")).await;
    assert_eq!(in_wheelchair["reachable_stops"], 0);
    assert_eq!(in_wheelchair["left_out_for_wheelchair"], *NOTHING_KNOWN);
}
