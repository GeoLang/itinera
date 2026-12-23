use std::time::{Duration, SystemTime};

use crate::fixture::{FeedText, at, straight_road};
use itinera_transit::gtfs_realtime::{
    Alert, EntitySelector, FeedEntity, FeedHeader, FeedMessage, StopScheduleRelationship,
    StopTimeEvent, StopTimeUpdate, TimeRange, TranslatedString, Translation, TripDescriptor,
    TripScheduleRelationship, TripUpdate,
};
use itinera_transit::{
    DEFAULT_MAX_WALK_S, Journey, Leg, LiveMessage, RideLeg, TransitError, TransitNetwork,
    Traveller, TripRequest, TripTime, parse_local_time,
};
use jiff::tz::TimeZone;

const NOW: &str = "2026-12-22T07:50";
const NO_PROBLEM: [&str; 0] = [];
const FIRST_BUS: &str = "trip-1";
const SLOW_BUS: &str = "trip-8";

fn unix_seconds(local_time: &str) -> u64 {
    let time_zone = TimeZone::get("America/Toronto").unwrap();
    let time = time_zone.to_ambiguous_timestamp(parse_local_time(local_time).unwrap());
    time.compatible().unwrap().as_second().cast_unsigned()
}

fn load(feeds: &[&FeedText]) -> TransitNetwork {
    let directory = tempfile::tempdir().unwrap();
    let paths: Vec<_> = feeds
        .iter()
        .enumerate()
        .map(|(index, feed)| feed.write_zip(directory.path(), &format!("feed-{index}.zip")))
        .collect();
    TransitNetwork::load(&paths, &straight_road()).unwrap()
}

fn live_message(sent_at: &str, zip: Option<&str>, entity: Vec<FeedEntity>) -> LiveMessage {
    LiveMessage {
        source: "live".to_string(),
        zip: zip.map(str::to_string),
        message: FeedMessage {
            header: FeedHeader {
                gtfs_realtime_version: "2.0".to_string(),
                timestamp: Some(unix_seconds(sent_at)),
            },
            entity,
        },
        read_at: system_time(sent_at),
    }
}

fn system_time(local_time: &str) -> SystemTime {
    SystemTime::UNIX_EPOCH + Duration::from_secs(unix_seconds(local_time))
}

fn apply(network: &TransitNetwork, entity: Vec<FeedEntity>) {
    let problems = network.apply_live(&[&live_message(NOW, None, entity)], system_time(NOW));
    assert_eq!(problems, NO_PROBLEM);
}

fn plan(
    network: &TransitNetwork,
    to_m: f64,
    departure: &str,
) -> Result<Vec<Journey>, TransitError> {
    network.plan(
        &straight_road(),
        &TripRequest {
            from: at(0.0, 0.0),
            to: at(to_m, 0.0),
            time: TripTime::DepartAt(parse_local_time(departure).unwrap()),
            max_walk_s: DEFAULT_MAX_WALK_S,
            traveller: Traveller::OnFoot,
        },
    )
}

fn journeys(network: &TransitNetwork, to_m: f64) -> Vec<Journey> {
    plan(network, to_m, "2026-12-22T07:55").unwrap()
}

fn rides(journey: &Journey) -> Vec<&RideLeg> {
    journey
        .legs
        .iter()
        .filter_map(|leg| match leg {
            Leg::Ride(ride) => Some(ride),
            Leg::Walk(_) => None,
        })
        .collect()
}

fn ride_times(network: &TransitNetwork, to_m: f64) -> Vec<Vec<String>> {
    let journeys = journeys(network, to_m);
    journeys.iter().map(ride_times_of).collect()
}

fn ride_times_of(journey: &Journey) -> Vec<String> {
    rides(journey)
        .iter()
        .map(|ride| {
            format!(
                "{} to {}",
                ride.departure.strftime("%H:%M"),
                ride.arrival.strftime("%H:%M")
            )
        })
        .collect()
}

const TO_C: f64 = 10_000.0;
const TO_E: f64 = 15_000.0;

fn trip(id: &str) -> TripDescriptor {
    TripDescriptor {
        trip_id: Some(id.to_string()),
        ..TripDescriptor::default()
    }
}

fn trip_update(trip: TripDescriptor, stop_time_update: Vec<StopTimeUpdate>) -> TripUpdate {
    TripUpdate {
        trip,
        stop_time_update,
        ..TripUpdate::default()
    }
}

fn entity(trip_update: TripUpdate) -> FeedEntity {
    FeedEntity {
        id: "1".to_string(),
        trip_update: Some(trip_update),
        alert: None,
    }
}

fn delay(seconds: i32) -> Option<StopTimeEvent> {
    Some(StopTimeEvent {
        delay: Some(seconds),
        time: None,
    })
}

fn leaves_late(stop: &str, seconds: i32) -> StopTimeUpdate {
    StopTimeUpdate {
        stop_id: Some(stop.to_string()),
        departure: delay(seconds),
        ..StopTimeUpdate::default()
    }
}

fn without_a_time(stop: &str, relationship: StopScheduleRelationship) -> StopTimeUpdate {
    StopTimeUpdate {
        stop_id: Some(stop.to_string()),
        schedule_relationship: Some(relationship.into()),
        ..StopTimeUpdate::default()
    }
}

fn late_first_bus() -> TripUpdate {
    trip_update(trip(FIRST_BUS), vec![leaves_late("A", 300)])
}

fn with_relationship(relationship: TripScheduleRelationship) -> TripUpdate {
    let descriptor = TripDescriptor {
        schedule_relationship: Some(relationship.into()),
        ..trip(FIRST_BUS)
    };
    trip_update(descriptor, Vec::new())
}

#[test]
fn a_delay_carries_to_later_stops_and_misses_the_connection() {
    let network = load(&[&FeedText::standard()]);

    apply(&network, vec![entity(late_first_bus())]);

    let journeys = journeys(&network, TO_E);
    assert_eq!(
        ride_times_of(&journeys[0]),
        ["08:05 to 08:25", "08:32 to 08:42"]
    );
    let first_and_second = rides(&journeys[0]);
    assert!(first_and_second[0].is_live);
    assert!(!first_and_second[1].is_live);
    let at_b = &first_and_second[0].stops_between[0];
    assert_eq!(at_b.arrival.strftime("%H:%M").to_string(), "08:15");
}

#[test]
fn a_cancelled_or_deleted_trip_is_not_used() {
    for relationship in [
        TripScheduleRelationship::Canceled,
        TripScheduleRelationship::Deleted,
    ] {
        let network = load(&[&FeedText::standard()]);

        apply(&network, vec![entity(with_relationship(relationship))]);

        assert_eq!(ride_times(&network, TO_E), [["08:05 to 08:50"]]);
    }
}

#[test]
fn a_skipped_stop_is_no_place_to_get_on_or_off() {
    let network = load(&[&FeedText::standard()]);
    let skips = |stop| {
        let update = without_a_time(stop, StopScheduleRelationship::Skipped);
        vec![entity(trip_update(trip(FIRST_BUS), vec![update]))]
    };

    apply(&network, skips("C"));
    assert_eq!(ride_times(&network, TO_C), [["08:10 to 08:30"]]);

    apply(&network, skips("A"));
    assert_eq!(ride_times(&network, TO_C), [["08:10 to 08:30"]]);

    apply(&network, skips("B"));
    let journeys = journeys(&network, TO_C);
    assert_eq!(ride_times_of(&journeys[0]), ["08:00 to 08:20"]);
    assert!(rides(&journeys[0])[0].stops_between.is_empty());
}

#[test]
fn updates_older_than_five_minutes_are_ignored() {
    let network = load(&[&FeedText::standard()]);
    let scheduled = ride_times(&network, TO_C);
    assert_eq!(scheduled, [["08:00 to 08:20"]]);
    let cancelled = with_relationship(TripScheduleRelationship::Canceled);
    let applied = |sent_at: &str, update: &TripUpdate| {
        let message = live_message(sent_at, None, vec![entity(update.clone())]);
        // a server that is stuck sends an old message with every answer
        let message = LiveMessage {
            read_at: system_time(NOW),
            ..message
        };
        assert_eq!(
            network.apply_live(&[&message], system_time(NOW)),
            NO_PROBLEM
        );
        ride_times(&network, TO_C) != scheduled
    };

    for update in [&late_first_bus(), &cancelled] {
        assert!(applied("2026-12-22T07:46", update));
        assert!(!applied("2026-12-22T07:44", update));
    }
    let measured_long_ago = TripUpdate {
        timestamp: Some(unix_seconds("2026-12-22T07:44")),
        ..late_first_bus()
    };
    assert!(!applied(NOW, &measured_long_ago));
}

#[test]
fn the_schedule_returns_when_no_new_message_is_read() {
    let network = load(&[&FeedText::standard()]);
    let message = live_message(
        NOW,
        None,
        vec![FeedEntity {
            alert: Some(alert_for("detour", on_route("1"))),
            ..entity(late_first_bus())
        }],
    );

    let alert_count = || rides(&journeys(&network, TO_C)[0])[0].alerts.len();

    network.apply_live(&[&message], system_time("2026-12-22T07:54"));
    assert_eq!(alert_count(), 1);
    assert_eq!(ride_times(&network, TO_C), [["08:05 to 08:25"]]);

    network.apply_live(&[&message], system_time("2026-12-22T07:56"));
    assert_eq!(alert_count(), 0);
    assert_eq!(ride_times(&network, TO_C), [["08:00 to 08:20"]]);
}

#[test]
fn a_time_has_priority_over_a_delay() {
    let network = load(&[&FeedText::standard()]);
    let arrival = Some(StopTimeEvent {
        delay: Some(300),
        time: Some(unix_seconds("2026-12-22T08:22").cast_signed()),
    });
    let at_c = StopTimeUpdate {
        stop_sequence: Some(2),
        arrival,
        ..StopTimeUpdate::default()
    };

    apply(
        &network,
        vec![entity(trip_update(trip(FIRST_BUS), vec![at_c]))],
    );

    assert_eq!(ride_times(&network, TO_C), [["08:00 to 08:22"]]);
}

#[test]
fn no_data_ends_a_delay_but_never_turns_time_back() {
    let network = load(&[&FeedText::standard()]);
    let late_until_b = |seconds| {
        let updates = vec![
            leaves_late("A", seconds),
            without_a_time("B", StopScheduleRelationship::NoData),
        ];
        vec![entity(trip_update(trip(FIRST_BUS), updates))]
    };

    apply(&network, late_until_b(300));
    assert_eq!(ride_times(&network, TO_C), [["08:05 to 08:20"]]);

    // 08:25 at A is after the scheduled 08:10 at B and 08:20 at C
    apply(&network, late_until_b(1_500));
    let bus_at_8_25 = plan(&network, TO_C, "2026-12-22T08:21").unwrap();
    assert_eq!(ride_times_of(&bus_at_8_25[0]), ["08:25 to 08:25"]);
}

#[test]
fn stops_behind_an_early_vehicle_are_not_after_it() {
    let network = load(&[&FeedText::standard()]);
    let early_at_c = StopTimeUpdate {
        stop_id: Some("C".to_string()),
        arrival: delay(-900),
        ..StopTimeUpdate::default()
    };

    apply(
        &network,
        vec![entity(trip_update(trip(FIRST_BUS), vec![early_at_c]))],
    );

    let journeys = plan(&network, TO_C, "2026-12-22T07:50").unwrap();
    let ride = rides(&journeys[0])[0];
    let at_b = &ride.stops_between[0].arrival;
    assert!(ride.departure <= *at_b && *at_b <= ride.arrival);
    assert_eq!(ride.arrival.strftime("%H:%M").to_string(), "08:05");
}

#[test]
fn an_update_that_does_not_fit_the_schedule_is_left_out() {
    let network = load(&[&FeedText::standard()]);
    let wrong_stop = StopTimeUpdate {
        stop_sequence: Some(0),
        ..leaves_late("B", 300)
    };
    let wrong_sequence = StopTimeUpdate {
        stop_sequence: Some(9),
        ..leaves_late("A", 300)
    };
    let year_2100 = StopTimeUpdate {
        departure: Some(StopTimeEvent {
            delay: None,
            time: Some(4_102_444_800),
        }),
        ..leaves_late("A", 0)
    };
    for updates in [
        vec![wrong_stop],
        vec![wrong_sequence],
        vec![leaves_late("D", 300)],
        vec![leaves_late("B", 300), leaves_late("A", 300)],
        vec![leaves_late("A", i32::MAX)],
        vec![year_2100],
        vec![without_a_time("A", StopScheduleRelationship::NoData)],
        vec![],
    ] {
        apply(
            &network,
            vec![entity(trip_update(trip(FIRST_BUS), updates))],
        );

        let journeys = journeys(&network, TO_C);
        assert_eq!(ride_times_of(&journeys[0]), ["08:00 to 08:20"]);
        assert!(!rides(&journeys[0])[0].is_live);
    }
}

#[test]
fn an_update_without_a_date_is_for_the_run_closest_to_now() {
    let network = load(&[&FeedText::standard()]);
    let on = |start_date: Option<&str>| {
        let descriptor = TripDescriptor {
            start_date: start_date.map(str::to_string),
            ..trip(FIRST_BUS)
        };
        vec![entity(trip_update(descriptor, vec![leaves_late("A", 300)]))]
    };
    let first_bus_on = |date: &str| {
        let journeys = plan(&network, TO_C, &format!("{date}T07:55")).unwrap();
        ride_times_of(&journeys[0])[0].clone()
    };

    apply(&network, on(None));
    assert_eq!(first_bus_on("2026-12-22"), "08:05 to 08:25");
    assert_eq!(first_bus_on("2026-12-23"), "08:00 to 08:20");

    apply(&network, on(Some("20261223")));
    assert_eq!(first_bus_on("2026-12-22"), "08:00 to 08:20");
    assert_eq!(first_bus_on("2026-12-23"), "08:05 to 08:25");

    // a sunday, without service
    apply(&network, on(Some("20261227")));
    assert_eq!(first_bus_on("2026-12-22"), "08:00 to 08:20");
}

#[test]
fn a_trip_of_yesterday_is_late_after_midnight() {
    let mut feed = FeedText::standard();
    let night_bus = feed.add_trip("1", &[("A", "24:10:00"), ("C", "24:30:00")]);
    let network = load(&[&feed]);
    let now = "2026-12-23T00:05";
    let update = trip_update(trip(&night_bus), vec![leaves_late("A", 300)]);

    let message = live_message(now, None, vec![entity(update)]);
    assert_eq!(
        network.apply_live(&[&message], system_time(now)),
        NO_PROBLEM
    );

    let journeys = plan(&network, TO_C, now).unwrap();
    assert_eq!(ride_times_of(&journeys[0]), ["00:15 to 00:35"]);
}

#[test]
fn a_start_time_picks_the_run_of_a_trip_with_frequencies() {
    let mut feed = FeedText::standard();
    feed.set(
        "frequencies.txt",
        "trip_id,start_time,end_time,headway_secs\ntrip-1,06:00:00,07:00:00,900",
    );
    let network = load(&[&feed]);
    let late_run = |start_time: Option<&str>| {
        let descriptor = TripDescriptor {
            start_time: start_time.map(str::to_string),
            ..trip(FIRST_BUS)
        };
        vec![entity(trip_update(descriptor, vec![leaves_late("A", 120)]))]
    };
    let first_after = |departure: &str| {
        let journeys = plan(&network, TO_C, departure).unwrap();
        ride_times_of(&journeys[0])[0].clone()
    };

    apply(&network, late_run(Some("06:15:00")));
    assert_eq!(first_after("2026-12-22T06:00"), "06:00 to 06:20");
    assert_eq!(first_after("2026-12-22T06:10"), "06:17 to 06:37");

    apply(&network, late_run(None));
    assert_eq!(first_after("2026-12-22T06:10"), "06:15 to 06:35");
}

#[test]
fn with_two_feeds_the_message_needs_the_name_of_its_zip() {
    let mut second = FeedText::standard();
    second.set_stops(&[
        ("A", 0.0),
        ("B", 4_000.0),
        ("C", 5_000.0),
        ("D", 10_250.0),
        ("E", 15_000.0),
    ]);
    let network = load(&[&FeedText::standard(), &second]);
    let apply_to = |zip: Option<&str>| {
        let cancelled = with_relationship(TripScheduleRelationship::Canceled);
        let message = live_message(NOW, zip, vec![entity(cancelled)]);
        network.apply_live(&[&message], system_time(NOW))
    };
    let to_c = |network: &TransitNetwork| ride_times(network, TO_C)[0].clone();

    assert!(apply_to(None)[0].contains("feed-0.zip=https"));
    assert!(apply_to(Some("other.zip"))[0].contains("other.zip is not loaded"));
    assert_eq!(to_c(&network), ["08:00 to 08:20"]);
    assert_eq!(apply_to(Some("feed-1.zip")), NO_PROBLEM);
    assert_eq!(to_c(&network), ["08:00 to 08:20"]);
    assert_eq!(apply_to(Some("feed-0.zip")), NO_PROBLEM);
    assert_eq!(to_c(&network), ["08:10 to 08:30"]);
}

#[test]
fn updates_for_another_timetable_are_a_problem() {
    let network = load(&[&FeedText::standard()]);
    let other = entity(trip_update(trip("other"), vec![leaves_late("A", 300)]));

    let problems = network.apply_live(&[&live_message(NOW, None, vec![other])], system_time(NOW));

    assert_eq!(problems, ["live: none of its 1 trips is in feed-0.zip"]);
}

fn alert_for(header: &str, informed_entity: EntitySelector) -> Alert {
    Alert {
        informed_entity: vec![informed_entity],
        header_text: Some(TranslatedString {
            translation: vec![Translation {
                text: header.to_string(),
                language: Some("en".to_string()),
            }],
        }),
        ..Alert::default()
    }
}

fn on_route(id: &str) -> EntitySelector {
    EntitySelector {
        route_id: Some(id.to_string()),
        ..EntitySelector::default()
    }
}

fn at_stop(id: &str) -> EntitySelector {
    EntitySelector {
        stop_id: Some(id.to_string()),
        ..EntitySelector::default()
    }
}

#[test]
fn a_ride_has_the_alerts_of_its_route_stops_and_trip() {
    let mut feed = FeedText::standard();
    let stops = [
        ("A", 0.0),
        ("B", 5e3),
        ("C", 1e4),
        ("D", 10_250.0),
        ("E", 1.5e4),
    ];
    let rows = stops.map(|(id, east_m)| {
        let station = if id == "E" { "S" } else { "" };
        format!("{id},{id},0,{:.12},0,{station}\n", at(east_m, 0.0).lon)
    });
    feed.set(
        "stops.txt",
        &format!(
            "stop_id,stop_name,stop_lat,stop_lon,location_type,parent_station\n{}S,S,0,0.13,1,",
            rows.concat()
        ),
    );
    let network = load(&[&feed]);
    let during = |start: &str, end: Option<&str>| TimeRange {
        start: Some(unix_seconds(start)),
        end: end.map(unix_seconds),
    };
    let on_trip = |id: &str| EntitySelector {
        trip: Some(trip(id)),
        ..EntitySelector::default()
    };
    let route_and_stop = |stop: &str| EntitySelector {
        stop_id: Some(stop.to_string()),
        ..on_route("1")
    };
    let mut over = alert_for("over", on_route("1"));
    over.active_period = vec![during("2026-12-22T07:00", Some("2026-12-22T07:59"))];
    let mut started = alert_for("started", on_route("1"));
    started.active_period = vec![during("2026-12-22T08:10", None)];
    let alerts = [
        alert_for("route 1", on_route("1")),
        alert_for("route 2", on_route("2")),
        alert_for("boards at A", at_stop("A")),
        alert_for("passes B", at_stop("B")),
        alert_for("station of E", at_stop("S")),
        alert_for("first bus", on_trip(FIRST_BUS)),
        alert_for("slow bus", on_trip(SLOW_BUS)),
        alert_for("route 1 at C", route_and_stop("C")),
        alert_for("route 1 at B", route_and_stop("B")),
        alert_for("unknown route", on_route("99")),
        alert_for("whole agency", EntitySelector::default()),
        over,
        started,
    ];

    let entities = alerts.map(|alert| FeedEntity {
        id: "1".to_string(),
        trip_update: None,
        alert: Some(alert),
    });
    apply(&network, entities.to_vec());

    let journeys = journeys(&network, TO_E);
    let headers = |ride: &RideLeg| -> Vec<String> {
        let text = |translations: &[Translation]| translations[0].text.clone();
        ride.alerts
            .iter()
            .map(|alert| text(&alert.header))
            .collect()
    };
    let first_and_second = rides(&journeys[0]);
    assert_eq!(
        headers(first_and_second[0]),
        [
            "route 1",
            "boards at A",
            "first bus",
            "route 1 at C",
            "started"
        ]
    );
    assert_eq!(headers(first_and_second[1]), ["route 2", "station of E"]);
    assert!(!first_and_second[0].is_live);
}

fn of_agency(id: &str) -> EntitySelector {
    EntitySelector {
        agency_id: Some(id.to_string()),
        ..EntitySelector::default()
    }
}

fn of_type(route_type: i32) -> EntitySelector {
    EntitySelector {
        route_type: Some(route_type),
        ..EntitySelector::default()
    }
}

fn apply_alerts(network: &TransitNetwork, zip: Option<&str>, alerts: Vec<Alert>) {
    let entities = alerts.into_iter().map(|alert| FeedEntity {
        id: "1".to_string(),
        trip_update: None,
        alert: Some(alert),
    });
    let message = live_message(NOW, zip, entities.collect());
    assert_eq!(
        network.apply_live(&[&message], system_time(NOW)),
        NO_PROBLEM
    );
}

fn agency_headers(network: &TransitNetwork, time: TripTime, journeys: &[Journey]) -> Vec<String> {
    network
        .agency_alerts(time, journeys)
        .iter()
        .map(|alert| alert.header[0].text.clone())
        .collect()
}

fn leaving_at(local_time: &str) -> TripTime {
    TripTime::DepartAt(parse_local_time(local_time).unwrap())
}

#[test]
fn an_agency_alert_is_for_the_trips_that_use_the_agency_or_its_route_type() {
    let mut feed = FeedText::standard();
    feed.set(
        "agency.txt",
        "agency_id,agency_name,agency_url,agency_timezone
1,West Transit,https://example.com,America/Toronto
2,East Transit,https://example.com,America/Toronto",
    );
    feed.set(
        "routes.txt",
        "route_id,agency_id,route_short_name,route_long_name,route_type,route_color
1,1,1,West,3,
2,2,2,East,0,
3,1,3,Slow,3,",
    );
    let network = load(&[&feed]);
    let mut detour = alert_for("detour of route 1", of_agency("1"));
    detour.informed_entity.push(on_route("1"));
    let mut unknown_route = alert_for("detour of a new route", of_agency("1"));
    unknown_route.informed_entity.push(on_route("99"));
    let type_in_agency = |header: &str, route_type: i32, agency: &str| {
        let selector = EntitySelector {
            route_type: Some(route_type),
            ..of_agency(agency)
        };
        alert_for(header, selector)
    };
    let alerts = vec![
        alert_for("west", of_agency("1")),
        alert_for("east", of_agency("2")),
        alert_for("unknown agency", of_agency("9")),
        alert_for("no selector value", EntitySelector::default()),
        alert_for("buses", of_type(3)),
        alert_for("trams", of_type(0)),
        alert_for("ferries", of_type(4)),
        type_in_agency("trams of west", 0, "1"),
        type_in_agency("trams of east", 0, "2"),
        detour,
        unknown_route,
    ];
    apply_alerts(&network, None, alerts);
    let time = leaving_at("2026-12-22T07:55");

    let on_west_only = journeys(&network, TO_C);
    assert_eq!(
        agency_headers(&network, time, &on_west_only),
        ["west", "buses"]
    );
    let first_ride = rides(&on_west_only[0])[0];
    assert_eq!(first_ride.alerts.len(), 1);
    assert_eq!(first_ride.alerts[0].header[0].text, "detour of route 1");

    let of_everyone = ["west", "east", "buses", "trams", "trams of east"];
    let on_both = journeys(&network, TO_E);
    assert_eq!(agency_headers(&network, time, &on_both), of_everyone);
    assert_eq!(agency_headers(&network, time, &[]), of_everyone);
    let on_foot = journeys(&network, 500.0);
    assert!(on_foot.iter().all(|journey| journey.ride_count() == 0));
    assert_eq!(agency_headers(&network, time, &on_foot), of_everyone);
}

#[test]
fn an_agency_alert_is_active_during_a_trip_or_at_the_requested_time() {
    let network = load(&[&FeedText::standard()]);
    let active = |header: &str, start: &str, end: &str| Alert {
        active_period: vec![TimeRange {
            start: Some(unix_seconds(start)),
            end: Some(unix_seconds(end)),
        }],
        ..alert_for(header, of_agency("1"))
    };
    let alerts = vec![
        active("before", "2026-12-22T07:00", "2026-12-22T07:56"),
        active("during", "2026-12-22T08:10", "2026-12-22T08:15"),
        active("after", "2026-12-22T08:25", "2026-12-22T09:00"),
    ];
    apply_alerts(&network, None, alerts);

    let time = leaving_at("2026-12-22T07:55");
    let bus_from_8_00_to_8_20 = journeys(&network, TO_C);
    assert_eq!(
        agency_headers(&network, time, &bus_from_8_00_to_8_20),
        ["during"]
    );
    assert_eq!(agency_headers(&network, time, &[]), ["before"]);
    let within = |minutes| TripTime::DepartWithin {
        from: parse_local_time("2026-12-22T07:55").unwrap(),
        minutes,
    };
    assert_eq!(
        agency_headers(&network, within(20), &[]),
        ["before", "during"]
    );
}

#[test]
fn an_agency_alert_is_only_for_the_agency_of_its_zip() {
    let mut second = FeedText::standard();
    second.set(
        "agency.txt",
        "agency_name,agency_url,agency_timezone\nNo Id Transit,https://example.com,America/Toronto",
    );
    second.set(
        "routes.txt",
        "route_id,route_short_name,route_type\n1,1,3\n2,2,0\n3,3,3",
    );
    second.set_stops(&[
        ("A", 0.0),
        ("B", 4_000.0),
        ("C", 5_000.0),
        ("D", 10_250.0),
        ("E", 15_000.0),
    ]);
    let network = load(&[&FeedText::standard(), &second]);
    let time = leaving_at("2026-12-22T07:55");
    let shown_to_c = |zip: &str| {
        apply_alerts(
            &network,
            Some(zip),
            vec![alert_for("strike", of_agency("1"))],
        );
        agency_headers(&network, time, &journeys(&network, TO_C)).len()
    };

    // C of the second zip is 5 km from the destination
    assert_eq!(shown_to_c("feed-0.zip"), 1);
    assert_eq!(shown_to_c("feed-1.zip"), 0);
    assert_eq!(agency_headers(&network, time, &[]), ["strike"]);
}

#[test]
fn bytes_that_are_no_message_are_refused() {
    for bytes in [b"<!DOCTYPE html>".as_slice(), b"", b"{\"error\": 1}"] {
        assert!(FeedMessage::read(bytes).is_err());
    }
}
