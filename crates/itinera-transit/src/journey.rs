use std::sync::Arc;

use itinera_core::RouteStep;
use itinera_graph::{Coord, Graph};
use jiff::{ToSpan, ZonedDateTime};

use crate::live::{LiveTimes, RiddenPart, ServiceAlert};
use crate::raptor::{FastestRides, Ride, Search};
use crate::ride_line::ride_line;
use crate::stop_walks::{ChangeWay, Place, StopWalk, StopWalks};
use crate::timetable::{PatternStop, Route, StopTime, Timetable};

#[derive(Debug)]
pub struct Journey {
    pub departure: ZonedDateTime,
    pub arrival: ZonedDateTime,
    pub legs: Vec<Leg>,
}

#[derive(Debug)]
pub enum Leg {
    Walk(WalkLeg),
    Ride(RideLeg),
}

#[derive(Debug)]
pub struct WalkLeg {
    pub departure: ZonedDateTime,
    pub arrival: ZonedDateTime,
    pub from: NamedPlace,
    pub to: NamedPlace,
    pub distance_m: f64,
    pub geometry: Vec<Coord>,
    pub steps: Vec<RouteStep>,
}

#[derive(Debug, Clone)]
pub struct NamedPlace {
    pub name: Option<String>,
    pub coord: Coord,
}

#[derive(Debug)]
pub struct RideLeg {
    pub departure: ZonedDateTime,
    pub arrival: ZonedDateTime,
    pub from: NamedPlace,
    pub to: NamedPlace,
    pub pickup_type: u8,
    pub drop_off_type: u8,
    pub route: Arc<Route>,
    pub headsign: Option<Arc<str>>,
    pub headway_s: Option<u32>,
    pub is_live: bool,
    pub alerts: Vec<Arc<ServiceAlert>>,
    pub stops_between: Vec<PassedStop>,
    pub geometry: Vec<Coord>,
}

#[derive(Debug)]
pub struct PassedStop {
    pub place: NamedPlace,
    pub arrival: ZonedDateTime,
}

fn seconds_from(start: &ZonedDateTime, end: &ZonedDateTime) -> i64 {
    end.timestamp().as_second() - start.timestamp().as_second()
}

pub fn local_time_with_offset(time: &ZonedDateTime) -> String {
    // jiff adds the zone name in brackets by default, which is not rfc 3339
    time.strftime("%Y-%m-%dT%H:%M:%S%:z").to_string()
}

impl Journey {
    pub fn duration_s(&self) -> i64 {
        seconds_from(&self.departure, &self.arrival)
    }

    pub fn ride_count(&self) -> usize {
        self.legs
            .iter()
            .filter(|leg| matches!(leg, Leg::Ride(_)))
            .count()
    }

    pub fn walk_s(&self) -> i64 {
        self.legs
            .iter()
            .map(|leg| match leg {
                Leg::Walk(walk) => seconds_from(&walk.departure, &walk.arrival),
                Leg::Ride(_) => 0,
            })
            .sum()
    }
}

pub(crate) struct JourneyBuilder<'request> {
    pub timetable: &'request Timetable,
    pub live: &'request LiveTimes,
    pub walks: &'request StopWalks,
    pub search: Search<'request>,
    pub graph: &'request Graph,
    pub origin: &'request Place,
    pub destination: &'request Place,
    pub access: &'request [StopWalk],
    pub egress: &'request [StopWalk],
}

impl JourneyBuilder<'_> {
    pub fn walk_all_the_way(&self, departure_s: i32, walk_s: u32) -> Journey {
        let arrival_s = departure_s + walk_s.cast_signed();
        let walk = self.walk_leg(
            departure_s,
            arrival_s,
            WalkEnd::unnamed(self.origin),
            WalkEnd::unnamed(self.destination),
        );
        Journey {
            departure: self.time(departure_s),
            arrival: self.time(arrival_s),
            legs: vec![Leg::Walk(walk)],
        }
    }

    pub fn journey(&self, fastest: FastestRides) -> Journey {
        let FastestRides {
            departure_s,
            mut rides,
            ..
        } = fastest;
        for change in 1..rides.len() {
            let (first, second) = (rides[change - 1], rides[change]);
            let shortest = self
                .possible_changes(first, second)
                .min_by_key(|change| change.walk_s)
                .expect("the search found one way to change");
            rides[change - 1].alight = shortest.alight;
            rides[change].board = shortest.board;
        }
        let first = rides[0];
        rides[0].board = self
            .first_boardings(first, departure_s)
            .max_by_key(|boarding| boarding.leave_s)
            .expect("the search found one stop to board at")
            .board;
        self.journey_with(&rides)
    }

    fn possible_changes(&self, first: Ride, second: Ride) -> impl Iterator<Item = PossibleChange> {
        let first_stops = self.pattern_stops(first);
        let second_stops = self.pattern_stops(second);
        let is_after_boarding = first.board + 1..first_stops.len();
        is_after_boarding
            .filter(|&alight| first_stops[alight].allows_alighting())
            .flat_map(move |alight| {
                let stop = first_stops[alight].stop as usize;
                let arrival_s = self.stop_time(first, alight).arrival_s;
                self.search
                    .changes
                    .leaving(stop)
                    .iter()
                    .flat_map(move |change| {
                        let ready_s = arrival_s + change.ready_after_s.cast_signed();
                        (0..second.alight)
                            .filter(move |&board| {
                                second_stops[board].stop == change.to
                                    && second_stops[board].allows_boarding()
                                    && self.stop_time(second, board).departure_s >= ready_s
                            })
                            .map(move |board| PossibleChange {
                                alight,
                                board,
                                walk_s: change.walk_s,
                            })
                    })
            })
    }

    fn first_boardings(&self, ride: Ride, departure_s: i32) -> impl Iterator<Item = FirstBoarding> {
        let stops = self.pattern_stops(ride);
        (0..ride.alight)
            .filter(|&board| stops[board].allows_boarding())
            .filter_map(move |board| {
                let walk_s = walk_at(self.access, stops[board].stop)?
                    .walk_s
                    .cast_signed();
                let leave_s = self.stop_time(ride, board).departure_s - walk_s;
                (leave_s >= departure_s).then_some(FirstBoarding { board, leave_s })
            })
    }

    fn pattern_stops(&self, ride: Ride) -> &[PatternStop] {
        let line = &self.search.day.lines[ride.line];
        &self.search.day.patterns[line.pattern as usize].stops
    }

    fn stop_time(&self, ride: Ride, position: usize) -> StopTime {
        self.search.day.stop_time(ride.line, ride.trip, position)
    }

    fn journey_with(&self, rides: &[Ride]) -> Journey {
        let stop_at = |ride: Ride, position: usize| self.pattern_stops(ride)[position].stop;
        let (first, last) = (rides[0], rides[rides.len() - 1]);
        let first_walk = walk_at(self.access, stop_at(first, first.board))
            .expect("the first stop is in walking distance");
        let last_walk = walk_at(self.egress, stop_at(last, last.alight))
            .expect("the last stop is in walking distance");
        let boarding_s = self.stop_time(first, first.board).departure_s;
        let alighting_s = self.stop_time(last, last.alight).arrival_s;
        let departure_s = boarding_s - first_walk.walk_s.cast_signed();
        let arrival_s = alighting_s + last_walk.walk_s.cast_signed();

        let mut legs = Vec::new();
        if boarding_s > departure_s {
            let first_stop = self.stop_behind(first_walk.stop, first_walk.door);
            let origin = WalkEnd::unnamed(self.origin);
            legs.push(Leg::Walk(self.walk_leg(
                departure_s,
                boarding_s,
                origin,
                first_stop,
            )));
        }
        for (index, &ride) in rides.iter().enumerate() {
            legs.push(Leg::Ride(self.ride_leg(ride)));
            if let Some(&next) = rides.get(index + 1) {
                let (from, to) = (stop_at(ride, ride.alight), stop_at(next, next.board));
                let start_s = self.stop_time(ride, ride.alight).arrival_s;
                legs.extend(self.change_leg(start_s, from, to).map(Leg::Walk));
            }
        }
        if arrival_s > alighting_s {
            let last_stop = self.stop_behind(last_walk.stop, last_walk.door);
            let destination = WalkEnd::unnamed(self.destination);
            legs.push(Leg::Walk(self.walk_leg(
                alighting_s,
                arrival_s,
                last_stop,
                destination,
            )));
        }
        Journey {
            departure: self.time(departure_s),
            arrival: self.time(arrival_s),
            legs,
        }
    }

    fn stop_behind(&self, stop: u32, door: u32) -> WalkEnd<'_> {
        WalkEnd {
            door: self.walks.door(door),
            place: self.named_place(stop),
        }
    }

    fn change_leg(&self, start_s: i32, from: u32, to: u32) -> Option<WalkLeg> {
        let change = self
            .walks
            .changes
            .leaving(from as usize)
            .iter()
            .find(|change| change.to == to)
            .expect("the change is one of the changes from this stop");
        let end_s = start_s + change.walk_s.cast_signed();
        match change.way {
            _ if from == to => None,
            ChangeWay::AlongTheStreet { .. } if change.walk_s == 0 => None,
            ChangeWay::AlongTheStreet { from_door, to_door } => Some(self.walk_leg(
                start_s,
                end_s,
                self.stop_behind(from, from_door),
                self.stop_behind(to, to_door),
            )),
            ChangeWay::InsideTheStation => {
                let (from, to) = (self.named_place(from), self.named_place(to));
                Some(WalkLeg {
                    departure: self.time(start_s),
                    arrival: self.time(end_s),
                    distance_m: from.coord.distance_to(to.coord),
                    geometry: vec![from.coord, to.coord],
                    from,
                    to,
                    steps: Vec::new(),
                })
            }
        }
    }

    fn walk_leg(&self, start_s: i32, end_s: i32, start: WalkEnd, end: WalkEnd) -> WalkLeg {
        let path = start
            .door
            .path_to(self.graph, end.door, &self.walks.profile);
        let mut geometry = vec![start.place.coord];
        geometry.extend(path.geometry);
        geometry.push(end.place.coord);
        geometry.dedup();
        WalkLeg {
            departure: self.time(start_s),
            arrival: self.time(end_s),
            distance_m: start.metres_to_door() + path.distance_m + end.metres_to_door(),
            geometry,
            steps: path.steps,
            from: start.place,
            to: end.place,
        }
    }

    fn ride_leg(&self, ride: Ride) -> RideLeg {
        let timetable = self.timetable;
        let day = self.search.day;
        let trip_in_line = day.trip(ride.line, ride.trip);
        let trip = &timetable.trips[trip_in_line.trip as usize];
        let pattern = &day.patterns[day.lines[ride.line].pattern as usize];
        let (board, alight) = (&pattern.stops[ride.board], &pattern.stops[ride.alight]);
        let departure = self.time(self.stop_time(ride, ride.board).departure_s);
        let arrival = self.time(self.stop_time(ride, ride.alight).arrival_s);
        let alerts = self.live.alerts_for(&RiddenPart {
            route: pattern.route,
            trip: trip_in_line.trip,
            board: board.stop,
            alight: alight.stop,
            departure: departure.timestamp(),
            arrival: arrival.timestamp(),
        });
        let stops_between = (ride.board + 1..ride.alight)
            .filter(|&position| !pattern.stops[position].is_skipped)
            .map(|position| PassedStop {
                place: self.named_place(pattern.stops[position].stop),
                arrival: self.time(self.stop_time(ride, position).arrival_s),
            })
            .collect();
        RideLeg {
            departure,
            arrival,
            from: self.named_place(board.stop),
            to: self.named_place(alight.stop),
            pickup_type: board.pickup_type,
            drop_off_type: alight.drop_off_type,
            route: timetable.routes[pattern.route as usize].clone(),
            headsign: trip.headsign.clone(),
            headway_s: trip.headway_s,
            is_live: trip_in_line.is_live,
            alerts,
            stops_between,
            geometry: ride_line(timetable, pattern, ride.board, ride.alight),
        }
    }

    fn named_place(&self, stop: u32) -> NamedPlace {
        let stop = &self.timetable.stops[stop as usize];
        NamedPlace {
            name: stop.name.clone(),
            coord: stop.coord,
        }
    }

    fn time(&self, seconds: i32) -> ZonedDateTime {
        (self.search.day.start + i64::from(seconds).seconds())
            .to_zoned_datetime(self.timetable.time_zone.clone())
    }
}

struct PossibleChange {
    alight: usize,
    board: usize,
    walk_s: u32,
}

struct FirstBoarding {
    board: usize,
    leave_s: i32,
}

fn walk_at(walks: &[StopWalk], stop: u32) -> Option<&StopWalk> {
    walks.iter().find(|walk| walk.stop == stop)
}

struct WalkEnd<'network> {
    door: &'network Place,
    place: NamedPlace,
}

impl<'network> WalkEnd<'network> {
    fn unnamed(door: &'network Place) -> Self {
        let place = NamedPlace {
            name: None,
            coord: door.coord,
        };
        Self { door, place }
    }

    fn metres_to_door(&self) -> f64 {
        self.place.coord.distance_to(self.door.coord)
    }
}
