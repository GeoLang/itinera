use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use axum::Router;
use axum::http::StatusCode;
use itinera_server::{AppState, LiveFeed};
use itinera_transit::gtfs_realtime::{
    Alert, EntitySelector, FeedEntity, FeedHeader, FeedMessage, StopTimeEvent, StopTimeUpdate,
    TranslatedString, Translation, TripDescriptor, TripUpdate,
};
use prost::Message;
use serde_json::{Value, json};

use crate::fixture::FeedText;
use crate::{CHECK_EVERY, get, plan_uri, state, state_with_feeds};

#[derive(Clone)]
struct Agency {
    answer: Arc<Mutex<(StatusCode, Vec<u8>)>>,
    request_count: Arc<AtomicUsize>,
}

impl Agency {
    fn answers(&self, status: StatusCode, body: &[u8]) {
        *self.answer.lock().unwrap() = (status, body.to_vec());
    }

    async fn is_read_twice(&self) {
        let before = self.request_count.load(Ordering::SeqCst);
        // the second new request starts after the answer to the first one is applied
        while self.request_count.load(Ordering::SeqCst) < before + 2 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }
}

async fn agency_on_loopback(body: &[u8]) -> (Agency, LiveFeed) {
    let agency = Agency {
        answer: Arc::new(Mutex::new((StatusCode::OK, body.to_vec()))),
        request_count: Arc::default(),
    };
    let served = agency.clone();
    let app = Router::new().fallback(move || async move {
        served.request_count.fetch_add(1, Ordering::SeqCst);
        served.answer.lock().unwrap().clone()
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let feed = format!("http://{address}/trips?format=binary");
    (agency, feed.parse().unwrap())
}

fn late_first_bus_with_an_alert() -> Vec<u8> {
    let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH);
    let trip_update = TripUpdate {
        trip: TripDescriptor {
            trip_id: Some("trip-1".to_string()),
            start_date: Some("20261222".to_string()),
            ..TripDescriptor::default()
        },
        stop_time_update: vec![StopTimeUpdate {
            stop_id: Some("A".to_string()),
            departure: Some(StopTimeEvent {
                delay: Some(300),
                time: None,
            }),
            ..StopTimeUpdate::default()
        }],
        ..TripUpdate::default()
    };
    let text = |text: &str| {
        let language = Some("en".to_string());
        let text = text.to_string();
        Some(TranslatedString {
            translation: vec![Translation { text, language }],
        })
    };
    let alert = Alert {
        informed_entity: vec![EntitySelector {
            route_id: Some("1".to_string()),
            ..EntitySelector::default()
        }],
        header_text: text("Detour"),
        url: text("https://example.com/detour"),
        ..Alert::default()
    };
    FeedMessage {
        header: FeedHeader {
            gtfs_realtime_version: "2.0".to_string(),
            timestamp: Some(now.unwrap().as_secs()),
        },
        entity: vec![FeedEntity {
            id: "1".to_string(),
            trip_update: Some(trip_update),
            alert: Some(alert),
        }],
    }
    .encode_to_vec()
}

async fn state_reading(directory: &Path, feed: LiveFeed, read_every: Duration) -> AppState {
    FeedText::standard().write_zip(directory, "equator.zip");
    let state = state_with_feeds(directory).await;
    state.with_live_feeds(vec![feed], read_every).unwrap()
}

async fn first_ride(state: &AppState) -> Value {
    let uri = plan_uri(0.0, 10_000.0, "&departure=2026-12-22T07:55");
    let (status, body) = get(state, &uri).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body["journeys"][0]["legs"][0].clone()
}

#[tokio::test]
async fn live_times_are_read_once_per_interval_and_not_per_request() {
    let directory = tempfile::tempdir().unwrap();
    let (agency, feed) = agency_on_loopback(&late_first_bus_with_an_alert()).await;
    let an_hour = Duration::from_hours(1);
    let state = state_reading(directory.path(), feed, an_hour).await;

    let live_ride = async {
        loop {
            let ride = first_ride(&state).await;
            if ride["live"] == true {
                break ride;
            }
            tokio::time::sleep(CHECK_EVERY).await;
        }
    };
    let ride = tokio::time::timeout(Duration::from_mins(1), live_ride)
        .await
        .expect("the message is applied");

    assert_eq!(ride["departure"], "2026-12-22T08:05:00-05:00");
    assert_eq!(ride["arrival"], "2026-12-22T08:25:00-05:00");
    assert_eq!(
        ride["alerts"],
        json!([{
            "header": [{"language": "en", "text": "Detour"}],
            "description": [],
            "url": [{"language": "en", "text": "https://example.com/detour"}]
        }])
    );
    for _ in 0..5 {
        first_ride(&state).await;
    }
    assert_eq!(agency.request_count.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn a_live_feed_that_fails_leaves_the_schedule_in_use() {
    let directory = tempfile::tempdir().unwrap();
    let message = late_first_bus_with_an_alert();
    let (agency, feed) = agency_on_loopback(b"<!DOCTYPE html>").await;
    let state = state_reading(directory.path(), feed, CHECK_EVERY).await;
    // field 15 with 32 MiB of zeros, a decoder skips it
    let mut too_long = message.clone();
    too_long.extend([0x7a, 0x80, 0x80, 0x80, 0x10]);
    too_long.resize(too_long.len() + 32 * 1024 * 1024, 0);
    assert!(FeedMessage::read(&too_long).is_ok());

    for (status, body) in [
        (StatusCode::OK, b"<!DOCTYPE html>".as_slice()),
        (StatusCode::INTERNAL_SERVER_ERROR, message.as_slice()),
        (StatusCode::OK, &message[..message.len() / 2]),
        (StatusCode::OK, &too_long),
    ] {
        agency.answers(status, body);
        agency.is_read_twice().await;
        let ride = first_ride(&state).await;
        assert_eq!(ride["departure"], "2026-12-22T08:00:00-05:00");
        assert_eq!(ride["live"], false);
        assert_eq!(ride["alerts"], json!([]));
    }

    agency.answers(StatusCode::OK, &message);
    agency.is_read_twice().await;
    assert_eq!(first_ride(&state).await["live"], true);
    agency.answers(StatusCode::INTERNAL_SERVER_ERROR, b"");
    agency.is_read_twice().await;
    assert_eq!(first_ride(&state).await["live"], true);
}

#[tokio::test]
async fn an_alert_for_a_whole_agency_is_in_the_answer_once_also_without_a_trip() {
    let strike = Alert {
        informed_entity: vec![EntitySelector {
            agency_id: Some("1".to_string()),
            ..EntitySelector::default()
        }],
        header_text: Some(TranslatedString {
            translation: vec![Translation {
                text: "Strike".to_string(),
                language: Some("en".to_string()),
            }],
        }),
        ..Alert::default()
    };
    let message = FeedMessage {
        header: FeedHeader {
            gtfs_realtime_version: "2.0".to_string(),
            timestamp: None,
        },
        entity: vec![FeedEntity {
            id: "1".to_string(),
            trip_update: None,
            alert: Some(strike),
        }],
    };
    let directory = tempfile::tempdir().unwrap();
    let (agency, feed) = agency_on_loopback(&message.encode_to_vec()).await;
    let state = state_reading(directory.path(), feed, CHECK_EVERY).await;
    agency.is_read_twice().await;
    let expected = json!([{
        "header": [{"language": "en", "text": "Strike"}], "description": [], "url": []
    }]);

    let uri = plan_uri(0.0, 15_000.0, "&departure=2026-12-22T07:55");
    let (status, body) = get(&state, &uri).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["alerts"], expected);
    for leg in body["journeys"][0]["legs"].as_array().unwrap() {
        assert!(leg["kind"] == "walk" || leg["alerts"] == json!([]));
    }

    let uri = plan_uri(0.0, 15_000.0, "&departure=2026-12-25T23:55");
    let (status, body) = get(&state, &uri).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert!(body["error"].as_str().unwrap().contains("no trip"));
    assert_eq!(body["alerts"], expected);
}

#[test]
fn a_live_feed_is_a_url_with_or_without_a_zip() {
    let shown = |text: &str| text.parse::<LiveFeed>().map(|feed| feed.to_string());

    let without_the_key = Ok("example.com/trips".to_string());
    assert_eq!(shown("https://example.com/trips?key=1"), without_the_key);
    assert_eq!(
        shown("a.zip=https://example.com/trips?key=1"),
        without_the_key
    );
    for refused in [
        "ttc.zip",
        "file:///etc/passwd",
        "ttc.zip=example.com",
        "https://",
    ] {
        assert!(shown(refused).is_err(), "{refused}");
    }

    let feed: LiveFeed = "https://example.com".parse().unwrap();
    let without_gtfs = state().with_live_feeds(vec![feed], CHECK_EVERY);
    assert!(without_gtfs.is_err());
}
