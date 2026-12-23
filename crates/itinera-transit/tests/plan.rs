mod fixture;
mod live;

use fixture::{FeedText, at, straight_road};
use geo::{Area, Contains, LineString, Point, Polygon};
use itinera_graph::{Coord, Graph};
use itinera_transit::{
    DEFAULT_MAX_WALK_S, FeedError, Journey, Leg, RideLeg, TransitError, TransitIsochrone,
    TransitIsochroneRequest, TransitNetwork, Traveller, TripRequest, TripTime,
    local_time_with_offset, parse_local_time,
};

fn feed_without_trips() -> FeedText {
    let mut feed = FeedText::standard();
    feed.set("trips.txt", "route_id,service_id,trip_id,trip_headsign");
    feed.set(
        "stop_times.txt",
        "trip_id,arrival_time,departure_time,stop_id,stop_sequence",
    );
    feed
}

fn load(feeds: &[&FeedText]) -> Result<TransitNetwork, FeedError> {
    let directory = tempfile::tempdir().unwrap();
    let paths: Vec<_> = feeds
        .iter()
        .enumerate()
        .map(|(index, feed)| feed.write_zip(directory.path(), &format!("feed-{index}.zip")))
        .collect();
    TransitNetwork::load(&paths, &straight_road())
}

fn plan_at(
    network: &TransitNetwork,
    from_m: f64,
    to_m: f64,
    time: TripTime,
    max_walk_s: u32,
) -> Result<Vec<Journey>, TransitError> {
    network.plan(
        &straight_road(),
        &TripRequest {
            from: at(from_m, 0.0),
            to: at(to_m, 0.0),
            time,
            max_walk_s,
            traveller: Traveller::OnFoot,
        },
    )
}

fn plan_within(
    network: &TransitNetwork,
    from_m: f64,
    to_m: f64,
    departure: &str,
    max_walk_s: u32,
) -> Result<Vec<Journey>, TransitError> {
    let time = TripTime::DepartAt(parse_local_time(departure).unwrap());
    plan_at(network, from_m, to_m, time, max_walk_s)
}

fn plan_window(
    network: &TransitNetwork,
    from_m: f64,
    to_m: f64,
    departure: &str,
    minutes: u32,
) -> Result<Vec<Journey>, TransitError> {
    let time = TripTime::DepartWithin {
        from: parse_local_time(departure).unwrap(),
        minutes,
    };
    plan_at(network, from_m, to_m, time, DEFAULT_MAX_WALK_S)
}

fn plan_arrival(
    network: &TransitNetwork,
    from_m: f64,
    to_m: f64,
    arrival: &str,
) -> Result<Vec<Journey>, TransitError> {
    let time = TripTime::ArriveBy(parse_local_time(arrival).unwrap());
    plan_at(network, from_m, to_m, time, DEFAULT_MAX_WALK_S)
}

fn plan(network: &TransitNetwork, from_m: f64, to_m: f64, departure: &str) -> Vec<Journey> {
    plan_within(network, from_m, to_m, departure, DEFAULT_MAX_WALK_S).unwrap()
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

fn summary(journeys: &[Journey]) -> Vec<String> {
    journeys
        .iter()
        .map(|journey| {
            format!(
                "{} to {}, {} rides",
                journey.departure.strftime("%H:%M:%S"),
                journey.arrival.strftime("%H:%M:%S"),
                journey.ride_count()
            )
        })
        .collect()
}

fn full_time(journeys: &[Journey]) -> String {
    let departure = &rides(&journeys[0])[0].departure;
    local_time_with_offset(departure)
}

fn no_journey(result: &Result<Vec<Journey>, TransitError>) -> bool {
    matches!(result, Err(TransitError::NoJourney))
}

#[test]
fn a_change_with_a_walk_arrives_before_the_direct_bus() {
    let network = load(&[&FeedText::standard()]).unwrap();

    let journeys = plan(&network, 0.0, 15_000.0, "2026-12-22T07:55");

    assert_eq!(
        summary(&journeys),
        [
            "08:00:00 to 08:34:00, 2 rides",
            "08:05:00 to 08:50:00, 1 rides"
        ]
    );
    let [Leg::Ride(first), Leg::Walk(walk), Leg::Ride(second)] = journeys[0].legs.as_slice() else {
        panic!("{:?}", journeys[0].legs);
    };
    assert_eq!(first.to.name.as_deref(), Some("C Street"));
    assert_eq!(
        first.stops_between[0].place.name.as_deref(),
        Some("B Street")
    );
    assert_eq!(first.route.color.as_deref(), Some("DA251D"));
    assert_eq!(first.headsign.as_deref(), Some("Route 1 headsign"));
    assert_eq!(walk.arrival.strftime("%H:%M:%S").to_string(), "08:23:00");
    assert!((walk.distance_m - 250.0).abs() < 0.01);
    assert_eq!(
        second.departure.strftime("%H:%M:%S").to_string(),
        "08:24:00"
    );
}

#[test]
fn the_first_walk_starts_just_in_time_for_the_bus() {
    let network = load(&[&FeedText::standard()]).unwrap();

    let journeys = plan(&network, 250.0, 10_000.0, "2026-12-22T07:50");

    assert_eq!(summary(&journeys), ["07:57:00 to 08:20:00, 1 rides"]);
    let Leg::Walk(walk) = &journeys[0].legs[0] else {
        panic!("{:?}", journeys[0].legs);
    };
    assert!((walk.distance_m - 250.0).abs() < 0.01);
    assert_eq!(walk.steps[0].name.as_deref(), Some("Equator Road"));
}

#[test]
fn a_direct_walk_is_a_journey_without_rides() {
    let network = load(&[&FeedText::standard()]).unwrap();

    let journeys = plan(&network, 0.0, 1_000.0, "2026-12-22T07:00");
    assert_eq!(summary(&journeys), ["07:00:00 to 07:12:00, 0 rides"]);

    let shorter = plan_within(&network, 0.0, 1_000.0, "2026-12-22T07:00", 600);
    assert!(no_journey(&shorter));
}

#[test]
fn the_way_from_a_stop_to_its_road_counts_as_walking() {
    let mut feed = FeedText::standard();
    feed.set(
        "stops.txt",
        &format!(
            "stop_id,stop_name,stop_lat,stop_lon\nA,A,{:.12},0\nB,B,0,{:.12}\nC,C,0,{:.12}\nD,D,0,0.1\nE,E,0,0.14",
            at(0.0, 250.0).lat,
            at(5_000.0, 0.0).lon,
            at(10_000.0, 0.0).lon
        ),
    );
    let network = load(&[&feed]).unwrap();

    let journeys = plan(&network, 250.0, 10_000.0, "2026-12-22T07:50");

    assert_eq!(summary(&journeys), ["07:54:00 to 08:20:00, 1 rides"]);
}

#[test]
fn walks_between_stops_are_one_hop() {
    let mut feed = feed_without_trips();
    feed.set_stops(&[
        ("O", 0.0),
        ("P", 5_000.0),
        ("Q", 5_400.0),
        ("R", 6_100.0),
        ("S", 15_000.0),
    ]);
    feed.add_trip("1", &[("O", "07:50:00"), ("P", "08:00:00")]);
    feed.add_trip("3", &[("O", "07:50:00"), ("Q", "08:06:00")]);
    feed.add_trip("2", &[("R", "08:16:00"), ("S", "08:30:00")]);
    let network = load(&[&feed]).unwrap();

    let journeys = plan(&network, 0.0, 15_000.0, "2026-12-22T07:45");

    assert_eq!(summary(&journeys), ["07:50:00 to 08:30:00, 2 rides"]);
    let Leg::Walk(walk) = &journeys[0].legs[1] else {
        panic!("{:?}", journeys[0].legs);
    };
    assert_eq!(walk.from.name.as_deref(), Some("Q Street"));
    // 700 m at 0.72 s per metre after 08:06
    assert_eq!(walk.arrival.strftime("%H:%M:%S").to_string(), "08:14:24");
}

#[test]
fn a_change_happens_where_the_walk_is_shortest() {
    let mut feed = feed_without_trips();
    feed.set_stops(&[("A", 0.0), ("B", 5_000.0), ("C", 5_400.0), ("E", 15_000.0)]);
    feed.add_trip(
        "1",
        &[("A", "08:00:00"), ("B", "08:10:00"), ("C", "08:11:00")],
    );
    feed.add_trip(
        "2",
        &[("B", "08:30:00"), ("C", "08:31:00"), ("E", "08:50:00")],
    );
    feed.add_trip("3", &[("C", "08:10:00"), ("B", "08:12:00")]);
    let network = load(&[&feed]).unwrap();

    let from_the_west = plan(&network, 0.0, 15_000.0, "2026-12-22T07:55");
    let near_the_second_stop = plan(&network, 5_300.0, 15_000.0, "2026-12-22T08:15");

    assert!(
        from_the_west[0]
            .legs
            .iter()
            .all(|leg| matches!(leg, Leg::Ride(_)))
    );
    assert_eq!(
        summary(&near_the_second_stop),
        ["08:29:48 to 08:50:00, 1 rides"]
    );
}

#[test]
fn a_faster_later_trip_is_found_behind_a_slower_one() {
    let mut feed = feed_without_trips();
    feed.add_trip("1", &[("A", "08:00:00"), ("C", "08:30:00")]);
    feed.add_trip("1", &[("A", "08:05:00"), ("C", "08:20:00")]);
    let network = load(&[&feed]).unwrap();

    let journeys = plan(&network, 0.0, 10_000.0, "2026-12-22T07:58");

    assert_eq!(summary(&journeys), ["08:05:00 to 08:20:00, 1 rides"]);
}

const MONDAYS: &str =
    "service_id,monday,tuesday,wednesday,thursday,friday,saturday,sunday,start_date,end_date
mondays,1,0,0,0,0,0,0,20261220,20270102";

#[test]
fn a_trip_after_midnight_belongs_to_the_day_before() {
    let mut feed = feed_without_trips();
    feed.set("calendar.txt", MONDAYS);
    feed.add_trip_on("mondays", "1", &[("A", "25:10:00"), ("C", "25:30:00")]);
    let network = load(&[&feed]).unwrap();

    let tuesday = plan(&network, 0.0, 10_000.0, "2026-12-22T01:00");
    assert_eq!(full_time(&tuesday), "2026-12-22T01:10:00-05:00");

    let monday = plan_within(&network, 0.0, 10_000.0, "2026-12-21T01:00", 900);
    assert!(no_journey(&monday));
}

#[test]
fn times_count_from_twelve_hours_before_noon_when_clocks_change() {
    let mut feed = feed_without_trips();
    feed.set(
        "calendar.txt",
        "service_id,monday,tuesday,wednesday,thursday,friday,saturday,sunday,start_date,end_date
sundays,0,0,0,0,0,0,1,20270301,20271130",
    );
    feed.add_trip_on("sundays", "1", &[("A", "00:25:00"), ("C", "00:45:00")]);
    feed.add_trip_on("sundays", "1", &[("A", "01:30:00"), ("C", "01:50:00")]);
    feed.add_trip_on("sundays", "1", &[("A", "08:00:00"), ("C", "08:20:00")]);
    let network = load(&[&feed]).unwrap();

    let first_after = |departure: &str| full_time(&plan(&network, 0.0, 10_000.0, departure));

    assert_eq!(first_after("2027-03-14T00:00"), "2027-03-14T00:30:00-05:00");
    assert_eq!(first_after("2027-03-14T07:00"), "2027-03-14T08:00:00-04:00");
    // 01:20 occurs twice on this day, first at -04:00 and an hour later at -05:00
    assert_eq!(first_after("2027-11-07T01:20"), "2027-11-07T01:25:00-04:00");
    assert_eq!(first_after("2027-11-07T01:26"), "2027-11-07T01:30:00-05:00");
}

#[test]
fn calendar_dates_replace_the_weekday_service_on_a_holiday() {
    let mut feed = feed_without_trips();
    feed.set(
        "calendar.txt",
        "service_id,monday,tuesday,wednesday,thursday,friday,saturday,sunday,start_date,end_date
weekdays,1,1,1,1,1,0,0,20261220,20270102
sundays,0,0,0,0,0,0,1,20261220,20270102",
    );
    feed.set(
        "calendar_dates.txt",
        "service_id,date,exception_type\nweekdays,20261225,2\nsundays,20261225,1",
    );
    feed.add_trip("1", &[("A", "08:00:00"), ("C", "08:20:00")]);
    feed.add_trip_on("sundays", "1", &[("A", "09:00:00"), ("C", "09:20:00")]);
    let network = load(&[&feed]).unwrap();

    let first_on = |date: &str| full_time(&plan(&network, 0.0, 10_000.0, &format!("{date}T06:00")));

    assert_eq!(first_on("2026-12-24"), "2026-12-24T08:00:00-05:00");
    assert_eq!(first_on("2026-12-25"), "2026-12-25T09:00:00-05:00");
    assert_eq!(first_on("2026-12-27"), "2026-12-27T09:00:00-05:00");
}

#[test]
fn a_feed_with_only_calendar_dates_has_service_on_those_dates() {
    let mut feed = FeedText::standard();
    feed.remove("calendar.txt");
    feed.set(
        "calendar_dates.txt",
        "service_id,date,exception_type\nweekdays,20261222,1\nweekdays,20261224,1",
    );
    let network = load(&[&feed]).unwrap();

    let journeys = plan(&network, 0.0, 10_000.0, "2026-12-22T07:00");
    assert_eq!(full_time(&journeys), "2026-12-22T08:00:00-05:00");
    let day_between = plan_within(&network, 0.0, 10_000.0, "2026-12-23T00:00", 900);
    assert!(no_journey(&day_between));
}

#[test]
fn a_date_outside_the_feed_is_refused_with_its_dates() {
    let network = load(&[&FeedText::standard()]).unwrap();

    let error = plan_within(&network, 0.0, 10_000.0, "2027-02-01T08:00", 900).unwrap_err();

    let message = error.to_string();
    for date in ["2027-02-01", "2026-12-20", "2027-01-02"] {
        assert!(message.contains(date), "{message}");
    }
}

#[test]
fn trips_after_midnight_run_out_the_morning_after_the_last_service_day() {
    let mut feed = feed_without_trips();
    feed.set(
        "calendar_dates.txt",
        "service_id,date,exception_type\nweekdays,20270102,1",
    );
    feed.add_trip("1", &[("A", "24:30:00"), ("C", "24:50:00")]);
    let network = load(&[&feed]).unwrap();

    let night_bus = "2027-01-03T00:30:00-05:00";
    let departing = plan(&network, 0.0, 10_000.0, "2027-01-03T00:20");
    assert_eq!(full_time(&departing), night_bus);
    let arriving = plan_arrival(&network, 0.0, 10_000.0, "2027-01-03T00:50").unwrap();
    assert_eq!(full_time(&arriving), night_bus);
    let reached = isochrone(&feed, 0.0, "2027-01-03T00:20", 2_400, DEFAULT_MAX_WALK_S);
    assert_eq!(reached.stops_reached_by_vehicle, 1);

    for after_the_last_trip in ["2027-01-03T00:51", "2027-01-04T00:30"] {
        assert!(matches!(
            plan_within(&network, 0.0, 10_000.0, after_the_last_trip, 900),
            Err(TransitError::OutsideServiceDates { .. })
        ));
    }
}

#[test]
fn an_empty_time_is_filled_by_distance() {
    let mut feed = feed_without_trips();
    feed.set_stops(&[("A", 0.0), ("M", 1_000.0), ("C", 3_000.0)]);
    feed.add_trip("1", &[("A", "08:00:00"), ("M", ""), ("C", "08:06:00")]);
    let network = load(&[&feed]).unwrap();

    let journeys = plan(&network, 1_000.0, 3_000.0, "2026-12-22T07:55");

    assert_eq!(summary(&journeys)[0], "08:02:00 to 08:06:00, 1 rides");
}

#[test]
fn a_frequency_becomes_one_trip_per_headway() {
    let mut feed = feed_without_trips();
    let trip = feed.add_trip("1", &[("A", "10:00:00"), ("C", "10:20:00")]);
    feed.set(
        "frequencies.txt",
        &format!("trip_id,start_time,end_time,headway_secs\n{trip},06:00:00,07:00:00,900"),
    );
    let network = load(&[&feed]).unwrap();

    for (departure, expected) in [
        ("05:00", "2026-12-22T06:00:00-05:00"),
        ("06:01", "2026-12-22T06:15:00-05:00"),
        ("06:16", "2026-12-22T06:30:00-05:00"),
        ("06:31", "2026-12-22T06:45:00-05:00"),
        ("06:46", "2026-12-23T06:00:00-05:00"),
    ] {
        let journeys = plan(&network, 0.0, 10_000.0, &format!("2026-12-22T{departure}"));
        assert_eq!(full_time(&journeys), expected);
        assert_eq!(rides(&journeys[0])[0].headway_s, Some(900));
    }
}

#[test]
fn boarding_and_alighting_bans_are_kept() {
    let trip_with_rules = |rules: [&str; 3]| {
        let mut feed = feed_without_trips();
        feed.set("trips.txt", "route_id,service_id,trip_id\n1,weekdays,t");
        feed.set(
            "stop_times.txt",
            &format!(
                "trip_id,arrival_time,departure_time,stop_id,stop_sequence,pickup_type,drop_off_type
t,08:00:00,08:00:00,A,1,{}
t,08:10:00,08:10:00,B,2,{}
t,08:20:00,08:20:00,C,3,{}",
                rules[0], rules[1], rules[2]
            ),
        );
        load(&[&feed]).unwrap()
    };
    let departure = "2026-12-22T07:00";

    let no_pickup = trip_with_rules(["0,0", "1,0", "0,0"]);
    assert!(no_journey(&plan_within(
        &no_pickup, 5_000.0, 10_000.0, departure, 900
    )));
    assert_eq!(plan(&no_pickup, 0.0, 10_000.0, departure).len(), 1);

    let no_drop_off = trip_with_rules(["0,0", "0,0", "0,1"]);
    assert!(no_journey(&plan_within(
        &no_drop_off,
        0.0,
        10_000.0,
        departure,
        900
    )));
    assert_eq!(plan(&no_drop_off, 0.0, 5_000.0, departure).len(), 1);

    let by_phone = trip_with_rules(["2,0", "0,0", "0,3"]);
    let journeys = plan(&by_phone, 0.0, 10_000.0, departure);
    let ride = rides(&journeys[0])[0];
    assert_eq!((ride.pickup_type, ride.drop_off_type), (2, 3));
}

#[test]
fn transfers_change_the_walk_between_two_stops() {
    let arrivals = |transfer: &str| {
        let mut feed = FeedText::standard();
        feed.set(
            "transfers.txt",
            &format!("from_stop_id,to_stop_id,transfer_type,min_transfer_time\n{transfer}"),
        );
        let network = load(&[&feed]).unwrap();
        summary(&plan(&network, 0.0, 15_000.0, "2026-12-22T07:55"))
    };
    let slow_bus = "08:05:00 to 08:50:00, 1 rides";

    assert_eq!(
        arrivals("C,D,1,"),
        ["08:00:00 to 08:33:00, 2 rides", slow_bus]
    );
    assert_eq!(
        arrivals("C,D,2,300"),
        ["08:00:00 to 08:42:00, 2 rides", slow_bus]
    );
    assert_eq!(arrivals("C,D,3,"), [slow_bus]);
}

#[test]
fn rows_with_a_pickup_window_and_trips_with_one_stop_are_skipped_and_counted() {
    let mut feed = FeedText::standard();
    feed.set(
        "trips.txt",
        "route_id,service_id,trip_id\n1,weekdays,t\n1,weekdays,on-demand",
    );
    feed.set(
        "stop_times.txt",
        "trip_id,arrival_time,departure_time,stop_id,stop_sequence,start_pickup_drop_off_window,end_pickup_drop_off_window
t,08:00:00,08:00:00,A,1,,
t,08:20:00,08:20:00,C,2,,
on-demand,07:00:00,07:00:00,A,1,,
on-demand,,,,2,07:00:00,19:00:00",
    );
    let network = load(&[&feed]).unwrap();

    assert_eq!(network.feeds()[0].skipped_pickup_window_rows, 1);
    assert_eq!(network.feeds()[0].skipped_trips_under_two_stops, 1);
    let journeys = plan(&network, 0.0, 10_000.0, "2026-12-22T06:55");
    assert_eq!(summary(&journeys), ["08:00:00 to 08:20:00, 1 rides"]);
}

#[test]
fn transfers_limited_to_a_route_are_skipped_and_counted() {
    let mut feed = FeedText::standard();
    feed.set(
        "transfers.txt",
        "from_stop_id,to_stop_id,transfer_type,from_route_id\nC,D,3,1\nC,D,0,",
    );
    let network = load(&[&feed]).unwrap();

    assert_eq!(network.feeds()[0].skipped_route_or_trip_transfers, 1);
    let journeys = plan(&network, 0.0, 15_000.0, "2026-12-22T07:55");
    assert_eq!(summary(&journeys)[0], "08:00:00 to 08:34:00, 2 rides");
}

fn feed_with_platforms_of_one_station(second_platform_m: f64) -> FeedText {
    let mut feed = FeedText::standard();
    feed.set(
        "stops.txt",
        &format!(
            "stop_id,stop_name,stop_lat,stop_lon,location_type,parent_station
A,A,0,0,,
B,B,0,{:.12},0,
C,C,0,{:.12},0,S
D,D,0,{:.12},0,S
E,E,0,{:.12},0,
S,Station,0,0.09,1,",
            at(5_000.0, 0.0).lon,
            at(10_000.0, 0.0).lon,
            at(second_platform_m, 0.0).lon,
            at(15_000.0, 0.0).lon
        ),
    );
    feed
}

#[test]
fn platforms_of_one_station_are_two_minutes_apart() {
    let network = load(&[&feed_with_platforms_of_one_station(10_100.0)]).unwrap();

    let journeys = plan(&network, 0.0, 15_000.0, "2026-12-22T07:55");

    // C at 08:20, 120 s of walking and 60 s for the change
    assert_eq!(summary(&journeys)[0], "08:00:00 to 08:33:00, 2 rides");
}

#[test]
fn far_platforms_of_one_station_are_not_walked_faster_than_a_straight_line() {
    let network = load(&[&feed_with_platforms_of_one_station(10_250.0)]).unwrap();

    let journeys = plan(&network, 0.0, 15_000.0, "2026-12-22T07:55");

    // C at 08:20, 180 s for 250 m and 60 s for the change
    assert_eq!(summary(&journeys)[0], "08:00:00 to 08:34:00, 2 rides");
}

#[test]
fn a_transfer_between_platforms_replaces_one_for_their_station() {
    let mut feed = feed_with_platforms_of_one_station(10_100.0);
    feed.set(
        "transfers.txt",
        "from_stop_id,to_stop_id,transfer_type,min_transfer_time\nC,D,1,\nS,S,2,600",
    );
    let network = load(&[&feed]).unwrap();
    let journeys = plan(&network, 0.0, 15_000.0, "2026-12-22T07:55");
    assert_eq!(summary(&journeys)[0], "08:00:00 to 08:32:00, 2 rides");

    feed.set(
        "transfers.txt",
        "from_stop_id,to_stop_id,transfer_type,min_transfer_time\nS,S,2,600",
    );
    let network = load(&[&feed]).unwrap();
    let journeys = plan(&network, 0.0, 15_000.0, "2026-12-22T07:55");
    assert_eq!(summary(&journeys)[0], "08:00:00 to 08:42:00, 2 rides");
}

#[test]
fn a_transfer_between_platforms_allows_a_change_their_station_forbids() {
    let first_journey = |transfers: &str| {
        let mut feed = feed_with_platforms_of_one_station(10_100.0);
        feed.set(
            "transfers.txt",
            &format!("from_stop_id,to_stop_id,transfer_type,min_transfer_time\n{transfers}"),
        );
        let network = load(&[&feed]).unwrap();
        summary(&plan(&network, 0.0, 15_000.0, "2026-12-22T07:55"))[0].clone()
    };

    assert_eq!(first_journey("S,S,3,"), "08:05:00 to 08:50:00, 1 rides");
    // C at 08:20, 120 s of walking and 60 s for the change
    let change_at_c = "08:00:00 to 08:33:00, 2 rides";
    assert_eq!(first_journey("S,S,3,\nC,D,2,120"), change_at_c);
    assert_eq!(first_journey("C,D,0,\nS,S,3,"), change_at_c);
}

fn load_error(feeds: &[&FeedText]) -> String {
    load(feeds).err().unwrap().to_string()
}

#[test]
fn a_broken_row_is_named_with_its_file_line_and_value() {
    let header = "trip_id,arrival_time,departure_time,stop_id,stop_sequence";
    let error_for_row = |row: &str| {
        let mut feed = FeedText::standard();
        feed.set(
            "stop_times.txt",
            &format!("{header}\ntrip-1,08:00:00,08:00:00,A,1\n{row}"),
        );
        load_error(&[&feed])
    };

    for (row, value) in [
        (
            "trip-1,08:10:00,08:10:00,nowhere,2",
            "unknown stop_id 'nowhere'",
        ),
        ("ghost,08:10:00,08:10:00,B,2", "unknown trip_id 'ghost'"),
        ("trip-1,8.10,08:10:00,B,2", "invalid arrival_time '8.10'"),
        (
            "trip-1,08:61:00,08:61:00,B,2",
            "invalid arrival_time '08:61:00'",
        ),
    ] {
        assert_eq!(
            error_for_row(row),
            format!("feed-0.zip: stop_times.txt line 3, {value}")
        );
    }
}

#[test]
fn unknown_routes_services_and_missing_files_fail_the_load() {
    let error_for_trip = |trip: &str| {
        let mut feed = FeedText::standard();
        feed.set("trips.txt", &format!("route_id,service_id,trip_id\n{trip}"));
        load_error(&[&feed])
    };
    assert!(error_for_trip("9,weekdays,t").contains("unknown route_id '9'"));
    assert!(error_for_trip("1,holidays,t").contains("unknown service_id 'holidays'"));

    let mut feed = FeedText::standard();
    feed.remove("stops.txt");
    assert_eq!(load_error(&[&feed]), "feed-0.zip: stops.txt is missing");
}

#[test]
fn a_trip_that_runs_backwards_in_time_fails_the_load() {
    let mut feed = feed_without_trips();
    feed.add_trip("1", &[("A", "08:00:00"), ("C", "07:59:00")]);

    let error = load_error(&[&feed]);

    assert!(
        error.contains("trip-1") && error.contains("stop_sequence 1"),
        "{error}"
    );
}

#[test]
fn feeds_in_two_time_zones_fail_the_load() {
    let mut paris = FeedText::standard();
    paris.set(
        "agency.txt",
        "agency_id,agency_name,agency_url,agency_timezone\n1,Paris,https://example.com,Europe/Paris",
    );

    let error = load_error(&[&FeedText::standard(), &paris]);

    assert!(
        error.contains("Europe/Paris") && error.contains("America/Toronto"),
        "{error}"
    );
}

#[test]
fn stops_outside_the_road_network_are_only_ridden_through() {
    let mut feed = FeedText::standard();
    feed.set_stops(&[
        ("A", 0.0),
        ("B", 900_000.0),
        ("C", 10_000.0),
        ("D", 10_250.0),
        ("E", 15_000.0),
    ]);
    let network = load(&[&feed]).unwrap();
    assert_eq!(network.feeds()[0].stops_outside_road_network, 1);
    let journeys = plan(&network, 0.0, 10_000.0, "2026-12-22T07:55");
    assert_eq!(summary(&journeys), ["08:00:00 to 08:20:00, 1 rides"]);

    feed.set_stops(&[
        ("A", 900_000.0),
        ("B", 900_100.0),
        ("C", 900_200.0),
        ("D", 900_300.0),
        ("E", 900_400.0),
    ]);
    let error = load_error(&[&feed]);
    assert!(error.contains("no stop is inside"), "{error}");
}

#[test]
fn a_journey_changes_between_two_feeds_with_the_same_ids() {
    let mut west = feed_without_trips();
    west.set_stops(&[("1", 0.0), ("2", 10_000.0)]);
    west.add_trip("1", &[("1", "08:00:00"), ("2", "08:20:00")]);
    let mut east = feed_without_trips();
    east.set_stops(&[("1", 10_250.0), ("2", 15_000.0)]);
    east.add_trip("1", &[("1", "08:24:00"), ("2", "08:34:00")]);
    let network = load(&[&west, &east]).unwrap();

    let journeys = plan(&network, 0.0, 15_000.0, "2026-12-22T07:55");

    assert_eq!(summary(&journeys), ["08:00:00 to 08:34:00, 2 rides"]);
    assert_eq!(network.feeds().len(), 2);
}

const SHAPED_TRIP: &str = "route_id,service_id,trip_id,shape_id\n1,weekdays,t,bent";

fn assert_line(actual: &[Coord], expected: &[Coord]) {
    assert_eq!(actual.len(), expected.len(), "{actual:?}");
    for (actual, expected) in actual.iter().zip(expected) {
        assert!(actual.distance_to(*expected) < 0.5, "{actual:?}");
    }
}

#[test]
fn a_ride_follows_its_part_of_the_shape() {
    let corners = [
        at(0.0, 0.0),
        at(5_000.0, 0.0),
        at(7_500.0, 2_000.0),
        at(10_000.0, 0.0),
    ];
    let ride_from_b_to_c = |with_distances: bool| {
        let shape_rows: Vec<String> = corners
            .iter()
            .enumerate()
            .map(|(index, corner)| {
                let distance = if with_distances {
                    (index * 10).to_string()
                } else {
                    String::new()
                };
                format!(
                    "bent,{:.12},{:.12},{index},{distance}",
                    corner.lat, corner.lon
                )
            })
            .collect();
        let mut feed = FeedText::standard();
        feed.set(
            "shapes.txt",
            &format!(
                "shape_id,shape_pt_lat,shape_pt_lon,shape_pt_sequence,shape_dist_traveled\n{}",
                shape_rows.join("\n")
            ),
        );
        feed.set("trips.txt", SHAPED_TRIP);
        let distances = if with_distances {
            ["0", "10", "30"]
        } else {
            ["", "", ""]
        };
        feed.set(
            "stop_times.txt",
            &format!(
                "trip_id,arrival_time,departure_time,stop_id,stop_sequence,shape_dist_traveled
t,08:00:00,08:00:00,A,1,{}\nt,08:10:00,08:10:00,B,2,{}\nt,08:20:00,08:20:00,C,3,{}",
                distances[0], distances[1], distances[2]
            ),
        );
        let network = load(&[&feed]).unwrap();
        let journeys = plan(&network, 5_000.0, 10_000.0, "2026-12-22T07:55");
        rides(&journeys[0])[0].geometry.clone()
    };

    for with_distances in [true, false] {
        assert_line(&ride_from_b_to_c(with_distances), &corners[1..]);
    }
}

#[test]
fn a_shape_that_comes_back_along_the_same_road_is_not_cut_short() {
    let mut feed = feed_without_trips();
    let far_end = at(10_000.0, 0.0);
    let on_the_way_back = at(0.0, 10.0);
    feed.set(
        "shapes.txt",
        &format!(
            "shape_id,shape_pt_lat,shape_pt_lon,shape_pt_sequence
bent,0,0,1\nbent,0,{:.12},2\nbent,{:.12},{:.12},3\nbent,{:.12},0,4",
            far_end.lon, on_the_way_back.lat, far_end.lon, on_the_way_back.lat
        ),
    );
    // the stop at 5,000 m is closer to the way back than to the way out
    feed.set(
        "stops.txt",
        &format!(
            "stop_id,stop_name,stop_lat,stop_lon\nA,A,0,0\nB,B,{:.12},{:.12}\nC,C,0,{:.12}\nD,D,{:.12},{:.12}",
            at(0.0, 6.0).lat,
            at(5_000.0, 0.0).lon,
            far_end.lon,
            on_the_way_back.lat,
            at(2_000.0, 0.0).lon
        ),
    );
    feed.set("trips.txt", SHAPED_TRIP);
    feed.set(
        "stop_times.txt",
        "trip_id,arrival_time,departure_time,stop_id,stop_sequence
t,08:00:00,08:00:00,A,1\nt,08:10:00,08:10:00,B,2\nt,08:20:00,08:20:00,C,3\nt,08:40:00,08:40:00,D,4",
    );
    let network = load(&[&feed]).unwrap();

    let journeys = plan(&network, 0.0, 5_000.0, "2026-12-22T07:55");

    let line = &rides(&journeys[0])[0].geometry;
    assert_line(line, &[at(0.0, 0.0), at(5_000.0, 0.0)]);
}

#[test]
fn a_departure_with_an_offset_is_refused() {
    for text in ["2026-12-22T08:30-05:00", "2026-12-22T08:30Z", "08:30", ""] {
        assert!(parse_local_time(text).is_err(), "{text}");
    }
    assert!(parse_local_time("2026-12-22T08:30:15").is_ok());
}

#[test]
fn a_window_has_every_departure_that_no_later_one_beats() {
    let network = load(&[&FeedText::standard()]).unwrap();

    let journeys = plan_window(&network, 0.0, 10_000.0, "2026-12-22T07:55", 30).unwrap();

    assert_eq!(
        summary(&journeys),
        [
            "08:00:00 to 08:20:00, 1 rides",
            "08:10:00 to 08:30:00, 1 rides",
            "08:20:00 to 08:40:00, 1 rides"
        ]
    );
}

#[test]
fn a_departure_beaten_by_one_after_the_window_is_left_out() {
    let mut feed = feed_without_trips();
    feed.add_trip("1", &[("A", "08:00:00"), ("C", "08:30:00")]);
    feed.add_trip("1", &[("A", "08:05:00"), ("C", "08:20:00")]);
    let network = load(&[&feed]).unwrap();
    let window = |minutes| plan_window(&network, 0.0, 10_000.0, "2026-12-22T07:58", minutes);

    assert!(matches!(
        window(2),
        Err(TransitError::NoJourneyInWindow { minutes: 2 })
    ));
    assert_eq!(
        summary(&window(7).unwrap()),
        ["08:05:00 to 08:20:00, 1 rides"]
    );
}

#[test]
fn a_window_has_the_direct_walk_once() {
    let mut feed = feed_without_trips();
    feed.set_stops(&[("A", 0.0), ("M", 1_000.0)]);
    feed.add_trip("1", &[("A", "07:10:00"), ("M", "07:13:00")]);
    feed.add_trip("1", &[("A", "07:20:00"), ("M", "07:33:00")]);
    let network = load(&[&feed]).unwrap();

    let journeys = plan_window(&network, 0.0, 1_000.0, "2026-12-22T07:00", 30).unwrap();

    // the bus at 07:20 takes longer than the walk of 720 s
    assert_eq!(
        summary(&journeys),
        [
            "07:00:00 to 07:12:00, 0 rides",
            "07:10:00 to 07:13:00, 1 rides"
        ]
    );
}

#[test]
fn a_window_is_one_to_120_minutes() {
    let network = load(&[&FeedText::standard()]).unwrap();
    let window = |minutes| plan_window(&network, 0.0, 10_000.0, "2026-12-22T07:55", minutes);

    for minutes in [0, 121] {
        let error = window(minutes).unwrap_err();
        assert!(error.to_string().contains("from 1 to 120"), "{error}");
    }
    assert_eq!(window(120).unwrap().len(), 3);
}

#[test]
fn an_arrival_time_gives_the_latest_departure_without_needless_waiting() {
    let network = load(&[&FeedText::standard()]).unwrap();
    let arriving_by = |arrival: &str| {
        let journeys = plan_arrival(&network, 0.0, 15_000.0, &format!("2026-12-22T{arrival}"));
        summary(&journeys.unwrap())
    };
    let with_a_change = "08:00:00 to 08:34:00, 2 rides";

    assert_eq!(arriving_by("08:35")[0], with_a_change);
    // the trip at 08:32 also reaches E in time, after a longer wait at D
    assert_eq!(arriving_by("08:45")[0], with_a_change);
    assert_eq!(arriving_by("08:50")[0], "08:05:00 to 08:50:00, 1 rides");
}

#[test]
fn an_arrival_has_a_direct_walk_that_ends_at_that_time() {
    let network = load(&[&FeedText::standard()]).unwrap();

    let journeys = plan_arrival(&network, 0.0, 1_000.0, "2026-12-22T07:12").unwrap();

    assert_eq!(summary(&journeys), ["07:00:00 to 07:12:00, 0 rides"]);
}

#[test]
fn an_arrival_after_midnight_uses_the_trips_of_the_day_before() {
    let mut feed = feed_without_trips();
    feed.set("calendar.txt", MONDAYS);
    feed.add_trip_on("mondays", "1", &[("A", "23:10:00"), ("C", "23:30:00")]);
    feed.add_trip_on("mondays", "1", &[("A", "25:10:00"), ("C", "25:30:00")]);
    let network = load(&[&feed]).unwrap();
    let first_by = |arrival: &str| plan_arrival(&network, 0.0, 10_000.0, arrival).unwrap();

    assert_eq!(
        full_time(&first_by("2026-12-22T01:30")),
        "2026-12-22T01:10:00-05:00"
    );
    assert_eq!(
        full_time(&first_by("2026-12-22T01:29")),
        "2026-12-21T23:10:00-05:00"
    );
    assert!(matches!(
        plan_arrival(&network, 0.0, 10_000.0, "2026-12-21T23:00"),
        Err(TransitError::NoJourneyBeforeArrival)
    ));
}

#[test]
fn an_arrival_in_the_last_hour_of_a_25_hour_day_is_found() {
    let mut feed = feed_without_trips();
    feed.set(
        "calendar.txt",
        "service_id,monday,tuesday,wednesday,thursday,friday,saturday,sunday,start_date,end_date
sundays,0,0,0,0,0,0,1,20270301,20271130",
    );
    feed.add_trip_on("sundays", "1", &[("A", "23:20:00"), ("C", "23:40:00")]);
    let network = load(&[&feed]).unwrap();

    let journeys = plan_arrival(&network, 0.0, 10_000.0, "2027-11-07T23:50").unwrap();

    assert_eq!(full_time(&journeys), "2027-11-07T23:20:00-05:00");
}

#[test]
fn an_arrival_keeps_boarding_bans_and_the_direction_of_transfers() {
    let mut feed = feed_without_trips();
    feed.set("trips.txt", "route_id,service_id,trip_id\n1,weekdays,t");
    feed.set(
        "stop_times.txt",
        "trip_id,arrival_time,departure_time,stop_id,stop_sequence,pickup_type,drop_off_type
t,08:00:00,08:00:00,A,1,0,0\nt,08:10:00,08:10:00,B,2,1,0\nt,08:20:00,08:20:00,C,3,0,0",
    );
    let network = load(&[&feed]).unwrap();
    let from = |from_m: f64| plan_arrival(&network, from_m, 10_000.0, "2026-12-22T09:00");
    assert_eq!(from(0.0).unwrap().len(), 1);
    assert!(from(5_000.0).is_err());

    let mut feed = FeedText::standard();
    feed.set(
        "transfers.txt",
        "from_stop_id,to_stop_id,transfer_type\nC,D,1\nD,C,3",
    );
    let network = load(&[&feed]).unwrap();
    let journeys = plan_arrival(&network, 0.0, 15_000.0, "2026-12-22T08:33").unwrap();
    assert_eq!(summary(&journeys), ["08:00:00 to 08:33:00, 2 rides"]);
}

const PATHWAY_COLUMNS: &str =
    "pathway_id,from_stop_id,to_stop_id,pathway_mode,is_bidirectional,length,traversal_time";

// B and C are platforms of station S, X is its entrance and N a node between them
fn feed_with_a_station(stop_access_of_b: &str, entrance_m: f64, pathways: &str) -> FeedText {
    let mut feed = feed_without_trips();
    feed.set(
        "stops.txt",
        &format!(
            "stop_id,stop_name,stop_lat,stop_lon,location_type,parent_station,stop_access
A,A,0,0,,,
B,B,0,{:.12},0,S,{stop_access_of_b}
C,C,0,{:.12},0,S,
E,E,0,{:.12},0,,
S,Station,0,{:.12},1,,
X,Entrance,0,{:.12},2,S,
N,Node,-2E-06,,3,S,
M,,,,3,S,
B1,Front of B,,,4,B,",
            at(5_000.0, 0.0).lon,
            at(5_250.0, 0.0).lon,
            at(15_000.0, 0.0).lon,
            at(5_000.0, 0.0).lon,
            at(entrance_m, 0.0).lon
        ),
    );
    if !pathways.is_empty() {
        feed.set("pathways.txt", &format!("{PATHWAY_COLUMNS}\n{pathways}"));
    }
    feed.add_trip("1", &[("A", "08:00:00"), ("B", "08:10:00")]);
    for (departure, arrival) in [
        ("08:12:00", "08:22:00"),
        ("08:13:00", "08:23:00"),
        ("08:14:00", "08:24:00"),
    ] {
        feed.add_trip("2", &[("C", departure), ("E", arrival)]);
    }
    feed
}

#[test]
fn a_change_between_platforms_takes_the_time_of_their_pathways() {
    let arrival = |pathways: &str| {
        let network = load(&[&feed_with_a_station("", 5_500.0, pathways)]).unwrap();
        let journeys = plan(&network, 0.0, 15_000.0, "2026-12-22T07:55");
        let Leg::Walk(walk) = &journeys[0].legs[1] else {
            panic!("{:?}", journeys[0].legs);
        };
        assert_eq!(walk.from.name.as_deref(), Some("B"));
        (
            summary(&journeys)[0].clone(),
            walk.arrival.strftime("%H:%M:%S").to_string(),
        )
    };
    let is_fast = |(journey, walk_end): (String, String)| {
        assert_eq!(journey, "08:00:00 to 08:23:00, 2 rides");
        walk_end
    };

    // 100 m without a time are 72 s, and the stairs are shorter than the elevator
    let through_a_node = "1,B,N,2,1,,30\n2,B,N,5,1,,90\n3,N,C,1,1,100,";
    assert_eq!(is_fast(arrival(through_a_node)), "08:11:42");
    let from_a_boarding_area = "1,B1,C,1,1,,102";
    assert_eq!(is_fast(arrival(from_a_boarding_area)), "08:11:42");
    let only_the_other_way = "1,C,B,4,0,,102";
    assert_eq!(is_fast(arrival(only_the_other_way)), "08:11:42");
    // 250 m in a straight line
    let without = (
        "08:00:00 to 08:24:00, 2 rides".to_string(),
        "08:13:00".to_string(),
    );
    assert_eq!(arrival(""), without);
    assert_eq!(arrival("1,B,X,1,1,,10"), without);
    let without_a_time = "1,B,N,1,1,,\n2,N,C,1,1,,10";
    assert_eq!(arrival(without_a_time), without);
}

#[test]
fn a_platform_with_pathways_is_reached_through_the_entrance() {
    let one_way_escalators = "1,X,B,4,0,,60\n2,B,X,4,0,,90";
    let network = load(&[&feed_with_a_station("", 5_500.0, one_way_escalators)]).unwrap();

    let journeys = plan(&network, 0.0, 5_000.0, "2026-12-22T07:55");
    // 90 s to the entrance and 360 s for 500 m of road
    assert_eq!(summary(&journeys), ["08:00:00 to 08:17:30, 1 rides"]);
    let Leg::Walk(walk) = &journeys[0].legs[1] else {
        panic!("{:?}", journeys[0].legs);
    };
    assert_eq!(walk.from.name.as_deref(), Some("B"));
    assert!((walk.distance_m - 1_000.0).abs() < 0.1);
    assert!(
        walk.geometry
            .iter()
            .any(|coord| coord.distance_to(at(5_500.0, 0.0)) < 0.1)
    );

    let mut feed = feed_with_a_station("", 5_500.0, one_way_escalators);
    feed.add_trip("3", &[("B", "09:00:00"), ("E", "09:20:00")]);
    let network = load(&[&feed]).unwrap();
    let journeys = plan(&network, 5_000.0, 15_000.0, "2026-12-22T08:30");
    assert_eq!(summary(&journeys), ["08:53:00 to 09:20:00, 1 rides"]);
    let journeys = plan_arrival(&network, 5_000.0, 15_000.0, "2026-12-22T09:20").unwrap();
    assert_eq!(summary(&journeys), ["08:53:00 to 09:20:00, 1 rides"]);
}

#[test]
fn stop_access_decides_between_the_street_and_the_entrance() {
    let arrival = |stop_access: &str, pathways: &str| {
        let feed = feed_with_a_station(stop_access, 5_100.0, pathways);
        let journeys = plan(&load(&[&feed]).unwrap(), 0.0, 5_000.0, "2026-12-22T07:55");
        journeys[0].arrival.strftime("%H:%M:%S").to_string()
    };

    let pathways = "1,X,B,1,1,,60";
    assert_eq!(arrival("", ""), "08:10:00");
    assert_eq!(arrival("1", pathways), "08:10:00");
    // 72 s for 100 m of road
    assert_eq!(arrival("", pathways), "08:12:12");
    // 120 s to an entrance without a pathway
    assert_eq!(arrival("0", ""), "08:13:12");
}

#[test]
fn a_subway_platform_without_pathways_is_two_minutes_from_the_street() {
    let arrival = |mut feed: FeedText, route_type: u16| {
        feed.set(
            "routes.txt",
            &format!(
                "route_id,agency_id,route_short_name,route_long_name,route_type
1,1,1,West,{route_type}\n2,1,2,East,0"
            ),
        );
        let network = load(&[&feed]).unwrap();
        let journeys = plan(&network, 0.0, 5_000.0, "2026-12-22T07:55");
        journeys[0].arrival.strftime("%H:%M:%S").to_string()
    };
    let without_a_station = || {
        let mut feed = feed_without_trips();
        feed.add_trip("1", &[("A", "08:00:00"), ("B", "08:10:00")]);
        feed
    };
    let with_an_entrance = |stop_access: &str| feed_with_a_station(stop_access, 5_100.0, "");

    for subway in [1, 401, 402, 500, 600] {
        assert_eq!(arrival(without_a_station(), subway), "08:12:00", "{subway}");
    }
    assert_eq!(arrival(without_a_station(), 0), "08:10:00");
    // 72 s for 100 m of road from the entrance
    assert_eq!(arrival(with_an_entrance(""), 1), "08:13:12");
    assert_eq!(arrival(with_an_entrance("1"), 1), "08:10:00");
    assert_eq!(arrival(with_an_entrance(""), 0), "08:10:00");
}

#[test]
fn a_broken_pathway_is_named_with_its_line_and_value() {
    for (row, value) in [
        ("1,B,nowhere,1,1,,60", "unknown to_stop_id 'nowhere'"),
        ("1,S,B,1,1,,60", "unknown from_stop_id 'S'"),
        ("1,X,B,8,1,,60", "invalid pathway_mode '8'"),
        ("1,X,B,1,2,,60", "invalid is_bidirectional '2'"),
        ("1,X,B,1,1,,-5", "invalid traversal_time '-5'"),
    ] {
        let feed = feed_with_a_station("", 5_500.0, row);
        assert_eq!(
            load_error(&[&feed]),
            format!("feed-0.zip: pathways.txt line 2, {value}")
        );
    }
}

fn feed_with_route_1_only() -> FeedText {
    let mut feed = feed_without_trips();
    feed.add_trip(
        "1",
        &[("A", "08:00:00"), ("B", "08:10:00"), ("C", "08:20:00")],
    );
    feed
}

fn isochrone(
    feed: &FeedText,
    from_m: f64,
    departure: &str,
    max_seconds: u32,
    max_walk_s: u32,
) -> TransitIsochrone {
    let network = load(&[feed]).unwrap();
    let request = TransitIsochroneRequest {
        from: at(from_m, 0.0),
        departure: parse_local_time(departure).unwrap(),
        max_seconds,
        max_walk_s,
        traveller: Traveller::OnFoot,
    };
    network.isochrone(&straight_road(), &request).unwrap()
}

fn polygons(isochrone: &TransitIsochrone) -> Vec<Polygon> {
    let mut polygons: Vec<Polygon> = isochrone
        .on_foot
        .polygons
        .iter()
        .map(|rings| {
            assert_eq!(rings.len(), 1, "no holes around a straight road");
            let ring: LineString = rings[0]
                .iter()
                .map(|coord| (coord.lon, coord.lat))
                .collect();
            Polygon::new(ring, Vec::new())
        })
        .collect();
    polygons.sort_by(|left, right| left.exterior().0[0].x.total_cmp(&right.exterior().0[0].x));
    polygons
}

fn covers(polygon: &Polygon, east_m: f64) -> bool {
    polygon.contains(&Point::new(at(east_m, 0.0).lon, 0.0))
}

fn assert_strip(polygon: &Polygon, from_m: f64, to_m: f64) {
    assert!(covers(polygon, from_m - 45.0) && covers(polygon, to_m + 45.0));
    assert!(!covers(polygon, from_m - 55.0) && !covers(polygon, to_m + 55.0));
    let square_metres = polygon.unsigned_area() / at(1.0, 0.0).lon.powi(2);
    let expected = (to_m - from_m) * 100.0 + std::f64::consts::PI * 50.0 * 50.0;
    assert!(
        (square_metres / expected - 1.0).abs() < 0.01,
        "{square_metres} is not {expected}"
    );
}

#[test]
fn each_stop_reached_has_a_separate_area_around_it() {
    let reached = isochrone(
        &feed_with_route_1_only(),
        0.0,
        "2026-12-22T08:00",
        1_800,
        DEFAULT_MAX_WALK_S,
    );

    assert_eq!(reached.stops_reached_by_vehicle, 2);
    assert_eq!(reached.on_foot.node_count, 11);
    let [around_a, around_b, around_c] = polygons(&reached).try_into().unwrap();
    assert_strip(&around_a, 0.0, 1_000.0);
    assert_strip(&around_b, 4_000.0, 6_000.0);
    assert_strip(&around_c, 9_500.0, 10_500.0);
}

#[test]
fn without_a_departure_in_time_the_area_is_the_walk() {
    let feed = feed_with_route_1_only();

    let reached = isochrone(&feed, 0.0, "2026-12-22T09:00", 600, DEFAULT_MAX_WALK_S);

    assert_eq!(reached.stops_reached_by_vehicle, 0);
    assert_eq!(reached.on_foot.node_count, 2);
    let [walk] = polygons(&reached).try_into().unwrap();
    assert_strip(&walk, 0.0, 500.0);
}

#[test]
fn a_place_reached_later_with_more_walking_left_is_walked_on_from() {
    let mut feed = feed_without_trips();
    feed.set_stops(&[("A", 0.0), ("B", 5_000.0), ("C", 6_000.0)]);
    feed.add_trip("1", &[("A", "08:00:00"), ("B", "08:05:00")]);
    feed.add_trip("2", &[("A", "08:00:00"), ("C", "08:18:00")]);

    let reached = isochrone(&feed, 0.0, "2026-12-22T08:00", 1_810, 725);

    // 720 s are 1,000 m, so 6,000 is reached from B at 08:17 with 5 s of walking left
    assert_eq!(reached.stops_reached_by_vehicle, 2);
    let [_, around_b_and_c] = polygons(&reached).try_into().unwrap();
    assert_strip(&around_b_and_c, 4_000.0, 7_000.0);
}

#[test]
fn a_stop_between_junctions_too_far_to_walk_to_has_a_circle_around_it() {
    let mut feed = feed_with_route_1_only();
    feed.set_stops(&[("A", 0.0), ("B", 5_250.0), ("C", 10_000.0)]);

    let reached = isochrone(&feed, 0.0, "2026-12-22T08:00", 600, 100);

    assert_eq!(reached.stops_reached_by_vehicle, 1);
    assert_eq!(reached.on_foot.node_count, 1);
    let [around_a, around_b] = polygons(&reached).try_into().unwrap();
    assert_strip(&around_a, 0.0, 0.0);
    assert_strip(&around_b, 5_250.0, 5_250.0);
}

#[test]
fn the_way_from_a_platform_to_its_entrance_uses_up_walking_time() {
    let mut feed = feed_with_route_1_only();
    feed.set(
        "stops.txt",
        &format!(
            "stop_id,stop_name,stop_lat,stop_lon,location_type,parent_station
A,A,0,0,,\nB,B,0,{0:.12},0,S\nC,C,0,{1:.12},,\nS,Station,0,{0:.12},1,\nX,Entrance,0,{0:.12},2,S",
            at(5_000.0, 0.0).lon,
            at(10_000.0, 0.0).lon
        ),
    );
    feed.set(
        "pathways.txt",
        "pathway_id,from_stop_id,to_stop_id,pathway_mode,is_bidirectional,traversal_time
1,B,X,1,1,300",
    );

    let reached = isochrone(&feed, 0.0, "2026-12-22T08:00", 1_199, DEFAULT_MAX_WALK_S);

    // 599 s left at B are 299 s at the entrance, under the 360 s to the next junction
    let [_, around_b] = polygons(&reached).try_into().unwrap();
    assert_strip(&around_b, 5_000.0, 5_000.0);
}

fn plan_in_wheelchair_on(
    graph: &Graph,
    network: &TransitNetwork,
    from_m: f64,
    to_m: f64,
    time: TripTime,
) -> Result<Vec<String>, String> {
    let request = TripRequest {
        from: at(from_m, 0.0),
        to: at(to_m, 0.0),
        time,
        max_walk_s: DEFAULT_MAX_WALK_S,
        traveller: Traveller::InWheelchair,
    };
    let journeys = network.plan(graph, &request);
    journeys
        .map(|journeys| summary(&journeys))
        .map_err(|error| error.to_string())
}

fn plan_in_wheelchair(
    network: &TransitNetwork,
    from_m: f64,
    to_m: f64,
    departure: &str,
) -> Result<Vec<String>, String> {
    let time = TripTime::DepartAt(parse_local_time(departure).unwrap());
    plan_in_wheelchair_on(&straight_road(), network, from_m, to_m, time)
}

fn set_accessible_trips(feed: &mut FeedText, trips: &[(&str, &str)]) {
    let rows: Vec<String> = (1..)
        .zip(trips)
        .map(|(number, (route, access))| format!("{route},weekdays,trip-{number},{access}"))
        .collect();
    feed.set(
        "trips.txt",
        &format!(
            "route_id,service_id,trip_id,wheelchair_accessible\n{}",
            rows.join("\n")
        ),
    );
}

fn set_accessible_stops(feed: &mut FeedText, access_of_stops: [&str; 5]) {
    let rows: Vec<String> = [
        ("A", 0.0),
        ("B", 5_000.0),
        ("C", 10_000.0),
        ("D", 10_250.0),
        ("E", 15_000.0),
    ]
    .iter()
    .zip(access_of_stops)
    .map(|((id, east_m), access)| format!("{id},{id},0,{:.12},{access}", at(*east_m, 0.0).lon))
    .collect();
    feed.set(
        "stops.txt",
        &format!(
            "stop_id,stop_name,stop_lat,stop_lon,wheelchair_boarding\n{}",
            rows.join("\n")
        ),
    );
}

#[test]
fn a_wheelchair_trip_skips_trips_that_are_not_marked_accessible() {
    let mut feed = feed_without_trips();
    for departure in [
        ["08:00:00", "08:20:00"],
        ["08:10:00", "08:30:00"],
        ["08:20:00", "08:40:00"],
    ] {
        feed.add_trip("1", &[("A", departure[0]), ("C", departure[1])]);
    }
    set_accessible_stops(&mut feed, ["1"; 5]);
    set_accessible_trips(&mut feed, &[("1", "2"), ("1", "1"), ("1", "0")]);
    let network = load(&[&feed]).unwrap();
    let from = || parse_local_time("2026-12-22T07:55").unwrap();

    let only_the_second = Ok(vec!["08:10:00 to 08:30:00, 1 rides".to_string()]);
    for time in [
        TripTime::DepartAt(from()),
        TripTime::DepartWithin {
            from: from(),
            minutes: 30,
        },
        TripTime::ArriveBy(parse_local_time("2026-12-22T08:45").unwrap()),
    ] {
        let journeys = plan_in_wheelchair_on(&straight_road(), &network, 0.0, 10_000.0, time);
        assert_eq!(journeys, only_the_second, "{time:?}");
    }
    let on_foot = plan(&network, 0.0, 10_000.0, "2026-12-22T07:55");
    assert_eq!(summary(&on_foot), ["08:00:00 to 08:20:00, 1 rides"]);
    let left_out = network.left_out_for_wheelchair();
    assert_eq!(left_out.trips_without_information, 1);
    assert_eq!(left_out.stops_without_information, 0);
}

#[test]
fn a_feed_without_accessibility_values_gives_no_wheelchair_trip_and_the_reason() {
    let network = load(&[&FeedText::standard()]).unwrap();

    let error = plan_in_wheelchair(&network, 0.0, 15_000.0, "2026-12-22T07:55").unwrap_err();

    assert!(error.contains("no trip found in the 24 hours"), "{error}");
    assert!(
        error.contains("no wheelchair information for 8 trips"),
        "{error}"
    );
}

#[test]
fn a_stop_that_is_not_marked_accessible_is_only_ridden_through() {
    let journeys = |access_of_stops: [&str; 5], to_m: f64| {
        let mut feed = FeedText::standard();
        set_accessible_stops(&mut feed, access_of_stops);
        set_accessible_trips(
            &mut feed,
            &[
                ("1", "1"),
                ("1", "1"),
                ("1", "1"),
                ("2", "1"),
                ("2", "1"),
                ("2", "1"),
                ("2", "1"),
                ("3", "1"),
            ],
        );
        plan_in_wheelchair(&load(&[&feed]).unwrap(), 0.0, to_m, "2026-12-22T07:55")
    };
    let with_a_change = "08:00:00 to 08:34:00, 2 rides".to_string();
    let slow_bus = "08:05:00 to 08:50:00, 1 rides".to_string();

    for not_marked in ["", "0", "2"] {
        assert_eq!(
            journeys(["1", not_marked, "1", "1", "1"], 15_000.0),
            Ok(vec![with_a_change.clone(), slow_bus.clone()])
        );
        assert!(journeys(["1", not_marked, "1", "1", "1"], 5_000.0).is_err());
        assert_eq!(
            journeys(["1", "1", not_marked, "1", "1"], 15_000.0),
            Ok(vec![slow_bus.clone()])
        );
    }
}

fn feed_with_an_accessible_station(
    [station, platform_b, entrance]: [&str; 3],
    pathways: &str,
) -> FeedText {
    let mut feed = feed_with_a_station("", 5_500.0, pathways);
    feed.set(
        "stops.txt",
        &format!(
            "stop_id,stop_name,stop_lat,stop_lon,location_type,parent_station,wheelchair_boarding
A,A,0,0,,,1
B,B,0,{0:.12},0,S,{platform_b}
C,C,0,{1:.12},0,S,1
E,E,0,{2:.12},0,,1
S,Station,0,{0:.12},1,,{station}
X,Entrance,0,{3:.12},2,S,{entrance}",
            at(5_000.0, 0.0).lon,
            at(5_250.0, 0.0).lon,
            at(15_000.0, 0.0).lon,
            at(5_500.0, 0.0).lon
        ),
    );
    set_accessible_trips(&mut feed, &[("1", "1"), ("2", "1"), ("2", "1"), ("2", "1")]);
    feed
}

#[test]
fn a_platform_and_an_entrance_without_a_value_have_the_one_of_their_station() {
    let is_reached = |access: [&str; 3]| {
        let feed = feed_with_an_accessible_station(access, "1,X,B,5,1,,60");
        let network = load(&[&feed]).unwrap();
        plan_in_wheelchair(&network, 0.0, 5_500.0, "2026-12-22T07:55").is_ok()
    };

    assert!(is_reached(["1", "", ""]));
    assert!(is_reached(["1", "0", "0"]));
    assert!(is_reached(["2", "1", "1"]));
    assert!(!is_reached(["2", "", "1"]));
    assert!(!is_reached(["2", "1", ""]));
    assert!(!is_reached(["1", "2", "1"]));
    assert!(!is_reached(["1", "1", "2"]));
    assert!(!is_reached(["", "", "1"]));
    assert!(!is_reached(["", "1", ""]));

    let feed = feed_with_an_accessible_station(["", "", ""], "1,X,B,5,1,,60");
    let left_out = load(&[&feed]).unwrap().left_out_for_wheelchair();
    assert_eq!(left_out.stops_without_information, 1);
    assert_eq!(left_out.entrances_without_information, 1);
}

#[test]
fn a_wheelchair_takes_the_elevator_and_not_the_stairs() {
    let journeys = |to_m: f64, pathways: &str| {
        let feed = feed_with_an_accessible_station(["1", "", ""], pathways);
        let network = load(&[&feed]).unwrap();
        let departure = "2026-12-22T07:55";
        (
            summary(&plan(&network, 0.0, to_m, departure))[0].clone(),
            plan_in_wheelchair(&network, 0.0, to_m, departure),
        )
    };
    let first = |(on_foot, in_wheelchair): (String, Result<Vec<String>, String>)| {
        (on_foot, in_wheelchair.unwrap()[0].clone())
    };

    let to_the_street = "1,X,B,2,1,,30\n2,X,B,5,1,,90";
    assert_eq!(
        first(journeys(5_500.0, to_the_street)),
        (
            "08:00:00 to 08:10:30, 1 rides".to_string(),
            "08:00:00 to 08:11:30, 1 rides".to_string()
        )
    );
    // the trips from C leave at 08:12 and 08:13, and a change takes 60 s more than the walk
    let to_the_other_platform = "1,B,C,2,1,,30\n2,B,C,5,1,,90";
    assert_eq!(
        first(journeys(15_000.0, to_the_other_platform)),
        (
            "08:00:00 to 08:22:00, 2 rides".to_string(),
            "08:00:00 to 08:23:00, 2 rides".to_string()
        )
    );
    for steps in ["2", "4"] {
        let only_steps = format!("1,B,C,{steps},1,,30\n2,B,X,{steps},1,,30");
        assert!(journeys(15_000.0, &only_steps).1.is_err());
        assert!(journeys(5_500.0, &only_steps).1.is_err());
    }
}

#[test]
fn an_elevator_in_one_direction_is_not_used_in_the_other_when_stairs_are_listed() {
    let mut feed = feed_with_an_accessible_station(["1", "", ""], "1,X,B,2,1,,30\n2,X,B,5,0,,90");
    feed.add_trip("3", &[("B", "09:00:00"), ("E", "09:20:00")]);
    set_accessible_trips(
        &mut feed,
        &[("1", "1"), ("2", "1"), ("2", "1"), ("2", "1"), ("3", "1")],
    );
    let network = load(&[&feed]).unwrap();

    let into_the_station = plan_in_wheelchair(&network, 5_500.0, 15_000.0, "2026-12-22T08:30");
    assert_eq!(
        into_the_station,
        Ok(vec!["08:58:30 to 09:20:00, 1 rides".to_string()])
    );
    assert!(plan_in_wheelchair(&network, 0.0, 5_500.0, "2026-12-22T07:55").is_err());
    let left_out = network.left_out_for_wheelchair();
    assert_eq!(left_out.accessible_stops_without_step_free_way, 1);
}

#[test]
fn a_wheelchair_does_not_use_steps_in_the_street() {
    let mut feed = feed_without_trips();
    feed.add_trip("1", &[("A", "08:00:00"), ("B", "08:10:00")]);
    set_accessible_stops(&mut feed, ["1"; 5]);
    set_accessible_trips(&mut feed, &[("1", "1")]);
    let directory = tempfile::tempdir().unwrap();
    let path = feed.write_zip(directory.path(), "feed.zip");
    let mut with_steps = straight_road();
    for edge in &mut with_steps.edges {
        if [edge.from.0, edge.to.0]
            .iter()
            .all(|junction| (10..=11).contains(junction))
        {
            edge.road_class = 11;
        }
    }
    let graph = Graph::build(with_steps.nodes, with_steps.edges);
    let network = TransitNetwork::load(&[path], &graph).unwrap();
    let time = TripTime::DepartAt(parse_local_time("2026-12-22T07:55").unwrap());

    let past_the_steps = TripRequest {
        from: at(0.0, 0.0),
        to: at(5_750.0, 0.0),
        time,
        max_walk_s: DEFAULT_MAX_WALK_S,
        traveller: Traveller::OnFoot,
    };
    let on_foot = network.plan(&graph, &past_the_steps).unwrap();
    assert_eq!(summary(&on_foot), ["08:00:00 to 08:19:00, 1 rides"]);
    let in_wheelchair = |to_m: f64| plan_in_wheelchair_on(&graph, &network, 0.0, to_m, time);
    assert!(in_wheelchair(5_750.0).is_err());
    assert_eq!(
        in_wheelchair(4_750.0),
        Ok(vec!["08:00:00 to 08:13:00, 1 rides".to_string()])
    );
}

#[test]
fn an_unknown_accessibility_value_fails_the_load() {
    let mut feed = FeedText::standard();
    set_accessible_stops(&mut feed, ["1", "3", "1", "1", "1"]);
    assert_eq!(
        load_error(&[&feed]),
        "feed-0.zip: stops.txt line 3, invalid wheelchair_boarding '3'"
    );

    let mut feed = FeedText::standard();
    set_accessible_trips(&mut feed, &[("1", "yes")]);
    assert_eq!(
        load_error(&[&feed]),
        "feed-0.zip: trips.txt line 2, invalid wheelchair_accessible 'yes'"
    );
}

#[test]
fn a_wheelchair_isochrone_has_only_the_accessible_stops() {
    let mut feed = feed_with_route_1_only();
    set_accessible_stops(&mut feed, ["1", "", "1", "1", "1"]);
    set_accessible_trips(&mut feed, &[("1", "1")]);
    let network = load(&[&feed]).unwrap();

    let request = TransitIsochroneRequest {
        from: at(0.0, 0.0),
        departure: parse_local_time("2026-12-22T08:00").unwrap(),
        max_seconds: 1_800,
        max_walk_s: DEFAULT_MAX_WALK_S,
        traveller: Traveller::InWheelchair,
    };
    let reached = network.isochrone(&straight_road(), &request).unwrap();

    assert_eq!(reached.stops_reached_by_vehicle, 1);
    let [around_a, around_c] = polygons(&reached).try_into().unwrap();
    assert_strip(&around_a, 0.0, 1_000.0);
    assert_strip(&around_c, 9_500.0, 10_500.0);
}
