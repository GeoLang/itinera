use std::sync::Arc;

use itinera_core::RouteStep;
use itinera_graph::{Coord, Graph};
use jiff::{ToSpan, ZonedDateTime};

use crate::raptor::{Ends, Ride, Search};
use crate::ride_line::ride_line;
use crate::stop_walks::{Place, StopWalk};
use crate::timetable::{PatternStop, Route, StopTime};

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
    pub search: Search<'request>,
    pub graph: &'request Graph,
    pub origin: &'request Place,
    pub destination: &'request Place,
    pub ends: Ends<'request>,
}

impl JourneyBuilder<'_> {
    pub fn journeys(&self) -> Vec<Journey> {
        let mut journeys: Vec<Journey> = self
            .search
            .fastest_rides(&self.ends)
            .into_iter()
            .map(|rides| self.journey(&self.with_shortest_walks(rides)))
            .collect();
        journeys.reverse();
        if let Some(walk_s) = self.ends.direct_walk_s {
            let departure_s = self.ends.departure_s;
            let arrival_s = departure_s + walk_s.cast_signed();
            let walk = self.walk_leg(departure_s, arrival_s, self.origin, self.destination);
            journeys.push(Journey {
                departure: self.time(departure_s),
                arrival: self.time(arrival_s),
                legs: vec![Leg::Walk(walk)],
            });
        }
        journeys
    }

    fn with_shortest_walks(&self, mut rides: Vec<Ride>) -> Vec<Ride> {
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
            .first_boardings(first)
            .max_by_key(|boarding| boarding.leave_s)
            .expect("the search found one stop to board at")
            .board;
        rides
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
                    .walks
                    .changes_from(stop)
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

    fn first_boardings(&self, ride: Ride) -> impl Iterator<Item = FirstBoarding> {
        let stops = self.pattern_stops(ride);
        (0..ride.alight)
            .filter(|&board| stops[board].allows_boarding())
            .filter_map(move |board| {
                let walk_s = walk_s(self.ends.access, stops[board].stop)?;
                let leave_s = self.stop_time(ride, board).departure_s - walk_s;
                (leave_s >= self.ends.departure_s).then_some(FirstBoarding { board, leave_s })
            })
    }

    fn pattern_stops(&self, ride: Ride) -> &[PatternStop] {
        let line = &self.search.day.lines[ride.line];
        &self.search.timetable.patterns[line.pattern as usize].stops
    }

    fn stop_time(&self, ride: Ride, position: usize) -> StopTime {
        self.search.day.stop_time(ride.line, ride.trip, position)
    }

    fn journey(&self, rides: &[Ride]) -> Journey {
        let stop_at = |ride: Ride, position: usize| self.pattern_stops(ride)[position].stop;
        let (first, last) = (rides[0], rides[rides.len() - 1]);
        let first_stop = stop_at(first, first.board);
        let last_stop = stop_at(last, last.alight);
        let boarding_s = self.stop_time(first, first.board).departure_s;
        let alighting_s = self.stop_time(last, last.alight).arrival_s;
        let departure_s = boarding_s
            - walk_s(self.ends.access, first_stop).expect("the first stop is in walking distance");
        let arrival_s = alighting_s
            + walk_s(self.ends.egress, last_stop).expect("the last stop is in walking distance");

        let place = |stop: u32| self.search.walks.place(stop as usize);
        let mut legs = Vec::new();
        if boarding_s > departure_s {
            let mut walk = self.walk_leg(departure_s, boarding_s, self.origin, place(first_stop));
            walk.to = self.named_place(first_stop);
            legs.push(Leg::Walk(walk));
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
            let mut walk =
                self.walk_leg(alighting_s, arrival_s, place(last_stop), self.destination);
            walk.from = self.named_place(last_stop);
            legs.push(Leg::Walk(walk));
        }
        Journey {
            departure: self.time(departure_s),
            arrival: self.time(arrival_s),
            legs,
        }
    }

    fn change_leg(&self, start_s: i32, from: u32, to: u32) -> Option<WalkLeg> {
        let walks = self.search.walks;
        let change = walks
            .changes_from(from as usize)
            .iter()
            .find(|change| change.to == to)
            .expect("the change is one of the changes from this stop");
        if change.walk_s == 0 {
            return None;
        }
        let end_s = start_s + change.walk_s.cast_signed();
        let (from_end, to_end) = (self.named_place(from), self.named_place(to));
        let station = |stop: u32| self.search.timetable.stops[stop as usize].station;
        if station(from).is_some() && station(from) == station(to) {
            return Some(WalkLeg {
                departure: self.time(start_s),
                arrival: self.time(end_s),
                distance_m: from_end.coord.distance_to(to_end.coord),
                geometry: vec![from_end.coord, to_end.coord],
                from: from_end,
                to: to_end,
                steps: Vec::new(),
            });
        }
        let (start, end) = (walks.place(from as usize), walks.place(to as usize));
        Some(WalkLeg {
            from: from_end,
            to: to_end,
            ..self.walk_leg(start_s, end_s, start, end)
        })
    }

    fn walk_leg(&self, start_s: i32, end_s: i32, start: &Place, end: &Place) -> WalkLeg {
        let path = start.path_to(self.graph, end);
        let unnamed = |place: &Place| NamedPlace {
            name: None,
            coord: place.coord,
        };
        WalkLeg {
            departure: self.time(start_s),
            arrival: self.time(end_s),
            from: unnamed(start),
            to: unnamed(end),
            distance_m: path.distance_m,
            geometry: path.geometry,
            steps: path.steps,
        }
    }

    fn ride_leg(&self, ride: Ride) -> RideLeg {
        let Search { timetable, day, .. } = &self.search;
        let trip = day.trip(timetable, ride.line, ride.trip);
        let pattern = &timetable.patterns[trip.pattern as usize];
        let (board, alight) = (&pattern.stops[ride.board], &pattern.stops[ride.alight]);
        let stops_between = (ride.board + 1..ride.alight)
            .map(|position| PassedStop {
                place: self.named_place(pattern.stops[position].stop),
                arrival: self.time(self.stop_time(ride, position).arrival_s),
            })
            .collect();
        RideLeg {
            departure: self.time(self.stop_time(ride, ride.board).departure_s),
            arrival: self.time(self.stop_time(ride, ride.alight).arrival_s),
            from: self.named_place(board.stop),
            to: self.named_place(alight.stop),
            pickup_type: board.pickup_type,
            drop_off_type: alight.drop_off_type,
            route: timetable.routes[pattern.route as usize].clone(),
            headsign: trip.headsign.clone(),
            headway_s: trip.headway_s,
            stops_between,
            geometry: ride_line(timetable, pattern, ride.board, ride.alight),
        }
    }

    fn named_place(&self, stop: u32) -> NamedPlace {
        let stop = &self.search.timetable.stops[stop as usize];
        NamedPlace {
            name: stop.name.clone(),
            coord: stop.coord,
        }
    }

    fn time(&self, seconds: i32) -> ZonedDateTime {
        (self.search.day.start + i64::from(seconds).seconds())
            .to_zoned_datetime(self.search.timetable.time_zone.clone())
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

fn walk_s(walks: &[StopWalk], stop: u32) -> Option<i32> {
    walks
        .iter()
        .find(|walk| walk.stop == stop)
        .map(|walk| walk.walk_s.cast_signed())
}
