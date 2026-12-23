use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::path::PathBuf;

use itinera_graph::{Coord, Graph};
use jiff::ToSpan;
use jiff::civil::{Date, date};

use crate::day_timetable::{DayTimetable, SECONDS_PER_DAY, seconds_between};
use crate::live::LiveTimes;
use crate::network::{DEFAULT_MAX_WALK_S, TransitNetwork, TripRequest, TripTime};
use crate::raptor::{Ends, Search};
use crate::stop_walks::{Place, StopWalk, StopWalks, direct_walk_s};
use crate::traveller::Traveller;

const MOST_RIDES: usize = 12;
const NEVER: i32 = i32::MAX;
const PAIRS_WITH_A_WINDOW_AND_AN_ARRIVAL: usize = 25;

struct FeedCounts {
    stops: usize,
    trips: usize,
    trips_on_december_22: usize,
    trips_with_a_ride_on_december_22: usize,
}

struct RandomNumbers(u64);

impl RandomNumbers {
    fn below(&mut self, limit: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % limit as u64) as usize
    }
}

struct ReferenceStopTime {
    sequence: u32,
    stop: usize,
    arrival_s: i32,
    departure_s: i32,
    allows_boarding: bool,
    allows_alighting: bool,
}

struct ReferenceTrip {
    service: String,
    takes_wheelchairs: bool,
    stop_times: Vec<ReferenceStopTime>,
}

struct ReferenceFeed {
    trips: Vec<ReferenceTrip>,
    calendar: Vec<HashMap<String, String>>,
    calendar_dates: Vec<HashMap<String, String>>,
    stops: Vec<HashMap<String, String>>,
}

struct Connection {
    departure_s: i32,
    arrival_s: i32,
    trip: usize,
    sequence: u32,
    from: usize,
    to: usize,
    allows_boarding: bool,
    allows_alighting: bool,
}

fn rows(path: &PathBuf, file: &str) -> Vec<HashMap<String, String>> {
    let mut archive = zip::ZipArchive::new(File::open(path).unwrap()).unwrap();
    csv::Reader::from_reader(archive.by_name(file).unwrap())
        .deserialize()
        .map(Result::unwrap)
        .collect()
}

fn clock_seconds(time: &str) -> i32 {
    time.split(':').fold(0, |seconds, part| {
        seconds * 60 + part.parse::<i32>().unwrap()
    })
}

impl ReferenceFeed {
    fn read(path: &PathBuf) -> Self {
        let mut trips = Vec::new();
        let mut trip_index = HashMap::new();
        for trip in rows(path, "trips.txt") {
            trip_index.insert(trip["trip_id"].clone(), trips.len());
            trips.push(ReferenceTrip {
                service: trip["service_id"].clone(),
                takes_wheelchairs: trip
                    .get("wheelchair_accessible")
                    .is_some_and(|value| value == "1"),
                stop_times: Vec::new(),
            });
        }

        let mut archive = zip::ZipArchive::new(File::open(path).unwrap()).unwrap();
        let mut reader = csv::Reader::from_reader(archive.by_name("stop_times.txt").unwrap());
        let headers = reader.headers().unwrap().clone();
        let index = |name: &str| headers.iter().position(|header| header == name).unwrap();
        let (trip_id, stop_id, sequence) =
            (index("trip_id"), index("stop_id"), index("stop_sequence"));
        let (arrival, departure) = (index("arrival_time"), index("departure_time"));
        let (pickup, drop_off) = (index("pickup_type"), index("drop_off_type"));
        // read_stop_times numbers stops in the order of their first row too
        let mut stop_index: HashMap<String, usize> = HashMap::new();
        let mut record = csv::StringRecord::new();
        while reader.read_record(&mut record).unwrap() {
            let stop = match stop_index.get(&record[stop_id]) {
                Some(&stop) => stop,
                None => {
                    stop_index.insert(record[stop_id].to_string(), stop_index.len());
                    stop_index.len() - 1
                }
            };
            trips[trip_index[&record[trip_id]]]
                .stop_times
                .push(ReferenceStopTime {
                    sequence: record[sequence].parse().unwrap(),
                    stop,
                    arrival_s: clock_seconds(&record[arrival]),
                    departure_s: clock_seconds(&record[departure]),
                    allows_boarding: &record[pickup] != "1",
                    allows_alighting: &record[drop_off] != "1",
                });
        }
        for trip in &mut trips {
            trip.stop_times.sort_by_key(|time| time.sequence);
        }
        Self {
            trips,
            calendar: rows(path, "calendar.txt"),
            calendar_dates: rows(path, "calendar_dates.txt"),
            stops: rows(path, "stops.txt"),
        }
    }

    fn accessible_places(&self) -> HashSet<[u64; 2]> {
        let access_of: HashMap<&str, &str> = self
            .stops
            .iter()
            .map(|row| (row["stop_id"].as_str(), row["wheelchair_boarding"].as_str()))
            .collect();
        let is_accessible =
            |row: &&HashMap<String, String>| match row["wheelchair_boarding"].as_str() {
                "" | "0" => access_of.get(row["parent_station"].as_str()) == Some(&"1"),
                access => access == "1",
            };
        self.stops
            .iter()
            .filter(|row| matches!(row["location_type"].as_str(), "" | "0"))
            .filter(is_accessible)
            .map(|row| {
                place_key(Coord::new(
                    row["stop_lat"].parse().unwrap(),
                    row["stop_lon"].parse().unwrap(),
                ))
            })
            .collect()
    }

    fn runs_on(&self, service: &str, date: Date) -> bool {
        let day = date.strftime("%Y%m%d").to_string();
        let exception = self
            .calendar_dates
            .iter()
            .find(|row| row["service_id"] == service && row["date"] == day);
        if let Some(exception) = exception {
            return exception["exception_type"] == "1";
        }
        let weekday = date.strftime("%A").to_string().to_lowercase();
        self.calendar.iter().any(|row| {
            row["service_id"] == service
                && row[&weekday] == "1"
                && (row["start_date"].as_str()..=row["end_date"].as_str()).contains(&day.as_str())
        })
    }

    fn services_on(&self, date: Date) -> HashMap<&str, bool> {
        let mut services = HashMap::new();
        for trip in &self.trips {
            services
                .entry(trip.service.as_str())
                .or_insert_with(|| self.runs_on(&trip.service, date));
        }
        services
    }

    // no clock change falls in the two weeks of either feed, so a day is 86,400 s
    fn connections_around(&self, date: Date, traveller: Traveller) -> Vec<Connection> {
        let mut connections = Vec::new();
        for days in -2..=1 {
            let services = self.services_on(date.checked_add(days.days()).unwrap());
            let shift_s = days * SECONDS_PER_DAY;
            for (trip_index, trip) in self.trips.iter().enumerate() {
                let can_ride = traveller == Traveller::OnFoot || trip.takes_wheelchairs;
                if !services[trip.service.as_str()] || !can_ride {
                    continue;
                }
                let trip_on_day = trip_index + (days + 2) as usize * self.trips.len();
                for pair in trip.stop_times.windows(2) {
                    connections.push(Connection {
                        departure_s: pair[0].departure_s + shift_s,
                        arrival_s: pair[1].arrival_s + shift_s,
                        trip: trip_on_day,
                        sequence: pair[0].sequence,
                        from: pair[0].stop,
                        to: pair[1].stop,
                        allows_boarding: pair[0].allows_boarding,
                        allows_alighting: pair[1].allows_alighting,
                    });
                }
            }
        }
        connections.sort_by_key(|connection| {
            (
                connection.departure_s,
                connection.arrival_s,
                connection.trip,
                connection.sequence,
            )
        });
        connections
    }

    fn connection_scan(
        &self,
        connections: &[Connection],
        walks: &StopWalks,
        stop_count: usize,
        ends: &Ends,
    ) -> Vec<RidesAndArrival> {
        let mut ready_s = vec![[NEVER; MOST_RIDES + 1]; stop_count];
        let mut arrival_s_by_rides = vec![vec![NEVER; stop_count]; MOST_RIDES + 1];
        let mut rides_on_trip = vec![usize::MAX; self.trips.len() * 4];
        for walk in ends.access {
            ready_s[walk.stop as usize][0] = ends.departure_s + walk.walk_s as i32;
        }
        let latest_s = ends.departure_s + SECONDS_PER_DAY;
        let first =
            connections.partition_point(|connection| connection.departure_s < ends.departure_s);
        for connection in &connections[first..] {
            if connection.departure_s > latest_s {
                break;
            }
            let rides = &mut rides_on_trip[connection.trip];
            if connection.allows_boarding {
                let fewest = ready_s[connection.from][..MOST_RIDES]
                    .iter()
                    .position(|&ready_s| ready_s <= connection.departure_s);
                if let Some(fewest) = fewest {
                    *rides = (fewest + 1).min(*rides);
                }
            }
            let rides = *rides;
            if rides == usize::MAX
                || !connection.allows_alighting
                || connection.arrival_s > latest_s
                || connection.arrival_s >= arrival_s_by_rides[rides][connection.to]
            {
                continue;
            }
            arrival_s_by_rides[rides][connection.to] = connection.arrival_s;
            for change in walks.changes.leaving(connection.to) {
                let ready_s = &mut ready_s[change.to as usize][rides];
                *ready_s = (connection.arrival_s + change.ready_after_s as i32).min(*ready_s);
            }
        }

        let mut best_s = ends
            .direct_walk_s
            .map_or(NEVER, |walk_s| ends.departure_s + walk_s as i32);
        let mut found = Vec::new();
        for (rides, arrival_s) in arrival_s_by_rides.iter().enumerate().skip(1) {
            let fastest_s = ends
                .egress
                .iter()
                .filter(|walk| arrival_s[walk.stop as usize] != NEVER)
                .map(|walk| arrival_s[walk.stop as usize] + walk.walk_s as i32)
                .min()
                .unwrap_or(NEVER);
            if fastest_s < best_s && fastest_s <= latest_s {
                best_s = fastest_s;
                found.push(RidesAndArrival {
                    rides,
                    arrival_s: fastest_s,
                });
            }
        }
        found
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct RidesAndArrival {
    rides: usize,
    arrival_s: i32,
}

fn place_key(coord: Coord) -> [u64; 2] {
    [coord.lat.to_bits(), coord.lon.to_bits()]
}

fn compare_with_connection_scan(city: &str, traveller: Traveller, expected: &FeedCounts) {
    let directory = PathBuf::from(std::env::var("ITINERA_TRANSIT_PROOF_DATA").unwrap());
    let feed_path = directory.join(format!("{city}.zip"));
    let graph_path = directory.join(format!("{city}.graph.bin"));
    let graph = Graph::from_bytes(&std::fs::read(graph_path).unwrap()).unwrap();
    let network = TransitNetwork::load(std::slice::from_ref(&feed_path), &graph).unwrap();
    let reference = ReferenceFeed::read(&feed_path);

    let feed = &network.feeds()[0];
    assert_eq!(feed.stops, expected.stops);
    assert_eq!(feed.trips, expected.trips);
    let services = reference.services_on(date(2026, 12, 22));
    let timetable = &network.timetable;
    let trips_with_a_ride_on_december_22 = timetable
        .trips
        .iter()
        .filter(|trip| {
            timetable.services[trip.service as usize].runs_on(date(2026, 12, 22))
                && traveller.can_use(trip.wheelchair_access)
        })
        .count();
    let reference_trips: Vec<&ReferenceTrip> = reference
        .trips
        .iter()
        .filter(|trip| {
            services[trip.service.as_str()]
                && (traveller == Traveller::OnFoot || trip.takes_wheelchairs)
        })
        .collect();
    assert_eq!(reference_trips.len(), expected.trips_on_december_22);
    let with_a_ride = reference_trips
        .iter()
        .filter(|trip| trip.stop_times.len() > 1);
    assert_eq!(
        with_a_ride.count(),
        expected.trips_with_a_ride_on_december_22
    );
    assert_eq!(
        trips_with_a_ride_on_december_22,
        expected.trips_with_a_ride_on_december_22
    );
    let walks = network.walks_of(&graph, traveller);
    let accessible_places = match traveller {
        Traveller::OnFoot => None,
        Traveller::InWheelchair => Some(reference.accessible_places()),
    };

    let mut random = RandomNumbers(20_261_222);
    let mut journeys_checked = 0;
    let stop_count = timetable.stops.len();
    // a tuesday, a holiday, a sunday and the last weekday of both feeds
    for day in [
        date(2026, 12, 22),
        date(2026, 12, 25),
        date(2026, 12, 27),
        date(2027, 1, 1),
    ] {
        let connections = reference.connections_around(day, traveller);
        let day_timetable = DayTimetable::build(timetable, day, traveller, &LiveTimes::default());
        for _ in 0..250 {
            let departure_s = random.below(SECONDS_PER_DAY as usize) as i32;
            let mut stop = || random.below(stop_count) as u32;
            let (from, to) = (stop(), stop());
            let ends = Ends {
                access: &[StopWalk {
                    stop: from,
                    walk_s: 0,
                    door: 0,
                }],
                egress: &[StopWalk {
                    stop: to,
                    walk_s: 0,
                    door: 0,
                }],
                departure_s,
                latest_arrival_s: departure_s + SECONDS_PER_DAY,
                direct_walk_s: None,
            };
            let search = Search {
                day: &day_timetable,
                changes: &walks.changes,
            };
            let found: Vec<RidesAndArrival> = search
                .fastest_rides(&ends)
                .iter()
                .map(|fastest| {
                    let last = fastest.rides[fastest.rides.len() - 1];
                    let last_stop_time = day_timetable.stop_time(last.line, last.trip, last.alight);
                    assert_eq!(fastest.arrival_s, last_stop_time.arrival_s);
                    RidesAndArrival {
                        rides: fastest.rides.len(),
                        arrival_s: fastest.arrival_s,
                    }
                })
                .collect();
            let scanned = reference.connection_scan(&connections, walks, stop_count, &ends);
            assert_eq!(
                found, scanned,
                "stop {from} to {to} on {day} at {departure_s} s"
            );
        }

        for pair in 0..250 {
            let departure_s = random.below(SECONDS_PER_DAY as usize) as i32;
            let mut near_a_stop = || {
                let stop = timetable.stops[random.below(stop_count)].coord;
                let mut offset = || (random.below(600) as f64 - 300.0) / 100_000.0;
                Coord::new(stop.lat + offset(), stop.lon + offset())
            };
            let (from, to) = (near_a_stop(), near_a_stop());
            let (Ok(origin), Ok(destination)) = (
                Place::snap(&graph, "origin", from, &walks.profile),
                Place::snap(&graph, "destination", to, &walks.profile),
            ) else {
                continue;
            };
            let direct_walk_s = direct_walk_s(
                &graph,
                &origin,
                &destination,
                DEFAULT_MAX_WALK_S,
                &walks.profile,
            );
            let (access, egress) = (
                walks.walks_to_stops(&graph, &origin, DEFAULT_MAX_WALK_S),
                walks.walks_from_stops(&graph, &destination, DEFAULT_MAX_WALK_S),
            );
            let scan_from = |departure_s: i32| {
                let ends = Ends {
                    access: &access,
                    egress: &egress,
                    direct_walk_s,
                    departure_s,
                    latest_arrival_s: departure_s + SECONDS_PER_DAY,
                };
                reference.connection_scan(&connections, walks, stop_count, &ends)
            };
            let mut scanned = scan_from(departure_s);
            scanned.reverse();
            scanned.extend(direct_walk_s.map(|walk_s| RidesAndArrival {
                rides: 0,
                arrival_s: departure_s + walk_s as i32,
            }));

            let local_time = day
                .at(0, 0, 0, 0)
                .checked_add(departure_s.seconds())
                .unwrap();
            let plan = |time: TripTime| {
                let request = TripRequest {
                    from,
                    to,
                    time,
                    max_walk_s: DEFAULT_MAX_WALK_S,
                    traveller,
                };
                let journeys = network.plan(&graph, &request).unwrap_or_default();
                for journey in &journeys {
                    check_that_legs_connect(journey, from, to);
                    if let Some(places) = &accessible_places {
                        check_that_rides_start_and_end_at(places, journey);
                    }
                }
                journeys
                    .iter()
                    .map(|journey| PlannedTimes {
                        rides: journey.ride_count(),
                        departure_s: seconds_between(
                            day_timetable.start,
                            journey.departure.timestamp(),
                        ),
                        arrival_s: seconds_between(
                            day_timetable.start,
                            journey.arrival.timestamp(),
                        ),
                    })
                    .collect::<Vec<_>>()
            };
            let planned: Vec<RidesAndArrival> = plan(TripTime::DepartAt(local_time))
                .iter()
                .map(PlannedTimes::rides_and_arrival)
                .collect();
            assert_eq!(planned, scanned, "{from:?} to {to:?} at {local_time}");

            if pair < PAIRS_WITH_A_WINDOW_AND_AN_ARRIVAL {
                let window = plan(TripTime::DepartWithin {
                    from: local_time,
                    minutes: 60,
                });
                check_window(&window, departure_s, direct_walk_s, scan_from);
                let by_arrival = plan(TripTime::ArriveBy(local_time));
                check_arrivals(&by_arrival, departure_s, direct_walk_s, scan_from);
                journeys_checked += window.len() + by_arrival.len();
            }
        }
    }
    assert!(journeys_checked > 400, "{city}: {journeys_checked}");
}

struct PlannedTimes {
    rides: usize,
    departure_s: i32,
    arrival_s: i32,
}

impl PlannedTimes {
    fn rides_and_arrival(&self) -> RidesAndArrival {
        RidesAndArrival {
            rides: self.rides,
            arrival_s: self.arrival_s,
        }
    }
}

fn check_window(
    window: &[PlannedTimes],
    start_s: i32,
    direct_walk_s: Option<u32>,
    scan_from: impl Fn(i32) -> Vec<RidesAndArrival>,
) {
    let end_s = start_s + 3_600;
    let latest_s = start_s + SECONDS_PER_DAY;
    let scan_until_latest = |departure_s: i32| {
        let mut scanned = scan_from(departure_s);
        scanned.retain(|scanned| scanned.arrival_s <= latest_s);
        scanned
    };
    let walks = window.iter().filter(|journey| journey.rides == 0).count();
    assert_eq!(walks, usize::from(direct_walk_s.is_some()));
    let with_rides = || window.iter().filter(|journey| journey.rides > 0);
    for journey in with_rides() {
        assert!((start_s..=end_s).contains(&journey.departure_s));
    }

    let after_the_window = scan_until_latest(end_s + 1);
    // the earliest arrivals change only one second after a departure
    let every_minute = (0..60).map(|minute| start_s + minute * 60);
    let around_departures =
        with_rides().flat_map(|journey| [journey.departure_s, journey.departure_s + 1]);
    for departure_s in every_minute.chain(around_departures) {
        let mut possible: Vec<RidesAndArrival> = with_rides()
            .filter(|journey| journey.departure_s >= departure_s)
            .map(PlannedTimes::rides_and_arrival)
            .chain(after_the_window.iter().copied())
            .collect();
        possible.sort_by_key(|journey| (journey.rides, journey.arrival_s));
        let mut best_s = direct_walk_s.map_or(NEVER, |walk_s| departure_s + walk_s as i32);
        possible.retain(|journey| {
            let is_faster = journey.arrival_s < best_s;
            best_s = best_s.min(journey.arrival_s);
            is_faster
        });
        assert_eq!(possible, scan_until_latest(departure_s), "{departure_s} s");
    }
}

fn check_arrivals(
    latest_first: &[PlannedTimes],
    arrival_s: i32,
    direct_walk_s: Option<u32>,
    scan_from: impl Fn(i32) -> Vec<RidesAndArrival>,
) {
    let fewest_rides_from = |departure_s: i32| {
        scan_from(departure_s)
            .into_iter()
            .find(|scanned| scanned.arrival_s <= arrival_s)
    };
    let mut from_s = arrival_s - SECONDS_PER_DAY;
    let mut fewest_rides_first = latest_first.iter().rev();
    if let Some(walk_s) = direct_walk_s {
        let walk = fewest_rides_first.next().unwrap();
        assert_eq!((walk.rides, walk.arrival_s), (0, arrival_s));
        assert_eq!(walk.departure_s, arrival_s - walk_s as i32);
        from_s = walk.departure_s + 1;
    }
    for journey in fewest_rides_first {
        let expected = Some(journey.rides_and_arrival());
        let rides = fewest_rides_from(from_s).map(|scanned| scanned.rides);
        assert_eq!(rides, Some(journey.rides), "from {from_s} by {arrival_s} s");
        assert_eq!(fewest_rides_from(journey.departure_s), expected);
        from_s = journey.departure_s + 1;
    }
    assert_eq!(fewest_rides_from(from_s), None, "{from_s} by {arrival_s} s");
}

fn check_that_rides_start_and_end_at(places: &HashSet<[u64; 2]>, journey: &crate::Journey) {
    for leg in &journey.legs {
        if let crate::Leg::Ride(ride) = leg {
            assert!(places.contains(&place_key(ride.from.coord)), "{journey:?}");
            assert!(places.contains(&place_key(ride.to.coord)), "{journey:?}");
        }
    }
}

fn check_that_legs_connect(journey: &crate::Journey, from: Coord, to: Coord) {
    use crate::Leg;
    let mut now = journey.departure.timestamp();
    let mut here = from;
    for leg in &journey.legs {
        let (departure, arrival, start, end) = match leg {
            Leg::Walk(walk) => (
                &walk.departure,
                &walk.arrival,
                walk.from.coord,
                walk.to.coord,
            ),
            Leg::Ride(ride) => (
                &ride.departure,
                &ride.arrival,
                ride.from.coord,
                ride.to.coord,
            ),
        };
        // a walk under half a second has no leg, that is at most 0.7 m
        assert!(here.distance_to(start) < 0.7, "{journey:?}");
        assert!(now <= departure.timestamp(), "{journey:?}");
        assert!(departure.timestamp() <= arrival.timestamp(), "{journey:?}");
        now = arrival.timestamp();
        here = end;
    }
    assert!(here.distance_to(to) < 0.7, "{journey:?}");
    assert_eq!(now, journey.arrival.timestamp());
}

#[test]
#[ignore = "needs the feeds and graphs from scripts/prove-transit.sh"]
fn monaco_journeys_match_a_connection_scan() {
    compare_with_connection_scan(
        "monaco",
        Traveller::OnFoot,
        &FeedCounts {
            stops: 93,
            trips: 2_441,
            trips_on_december_22: 1_318,
            trips_with_a_ride_on_december_22: 1_318,
        },
    );
}

#[test]
#[ignore = "needs the feeds and graphs from scripts/prove-transit.sh"]
fn toronto_journeys_match_a_connection_scan() {
    compare_with_connection_scan(
        "toronto",
        Traveller::OnFoot,
        &FeedCounts {
            stops: 9_330,
            trips: 198_967,
            trips_on_december_22: 38_168,
            // 9 trips of route 507 have one stop
            trips_with_a_ride_on_december_22: 38_159,
        },
    );
}

#[test]
#[ignore = "needs the feeds and graphs from scripts/prove-transit.sh"]
fn toronto_wheelchair_journeys_match_a_connection_scan() {
    compare_with_connection_scan(
        "toronto",
        Traveller::InWheelchair,
        &FeedCounts {
            stops: 9_330,
            trips: 198_967,
            trips_on_december_22: 34_092,
            trips_with_a_ride_on_december_22: 34_092,
        },
    );
}
