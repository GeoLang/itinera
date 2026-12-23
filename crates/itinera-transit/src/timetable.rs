use std::sync::Arc;

use itinera_graph::Coord;
use jiff::civil::Date;
use jiff::tz::TimeZone;

// gtfs pickup_type and drop_off_type 1 mean boarding or alighting is not allowed
const NOT_ALLOWED: u8 = 1;

pub(crate) struct Timetable {
    pub feeds: Vec<Feed>,
    pub time_zone: TimeZone,
    pub stops: Vec<Stop>,
    pub routes: Vec<Arc<Route>>,
    pub patterns: Vec<StopPattern>,
    pub trips: Vec<Trip>,
    pub stop_times: Vec<StopTime>,
    pub shapes: Vec<Shape>,
    pub services: Vec<Service>,
    pub transfers: Vec<Transfer>,
    pub station_walks: Vec<StationWalk>,
    pub entrances: Vec<Entrance>,
    pub station_count: usize,
    pub latest_time_s: i32,
}

#[derive(Debug, Clone)]
pub struct Feed {
    pub file: String,
    pub publisher: Option<String>,
    pub version: Option<String>,
    pub agencies: Vec<String>,
    pub service_start: Date,
    pub service_end: Date,
    pub stops: usize,
    pub routes: usize,
    pub trips: usize,
    pub skipped_trips_under_two_stops: usize,
    pub skipped_pickup_window_rows: usize,
    pub skipped_route_or_trip_transfers: usize,
    pub stops_outside_road_network: usize,
}

pub(crate) struct Stop {
    pub feed: usize,
    pub name: Option<String>,
    pub coord: Coord,
    pub station: Option<u32>,
    pub street_access: StreetAccess,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum StreetAccess {
    NotInTheFeed,
    AtTheStop,
    ThroughEntrances,
}

pub(crate) struct Entrance {
    pub coord: Coord,
    pub stops: Vec<StopBehindDoor>,
}

#[derive(Clone, Copy)]
pub(crate) struct StopBehindDoor {
    pub stop: u32,
    pub from_street_s: u32,
    pub to_street_s: u32,
}

pub(crate) struct StationWalk {
    pub from: u32,
    pub to: u32,
    pub walk_s: u32,
}

#[derive(Debug)]
pub struct Route {
    pub short_name: Option<String>,
    pub long_name: Option<String>,
    pub route_type: u16,
    pub color: Option<String>,
    pub agency: String,
}

impl Route {
    pub(crate) fn is_subway(&self) -> bool {
        // gtfs extended route types have metros in 401 and 402, and in the 500s and 600s
        matches!(self.route_type, 1 | 401 | 402 | 500..=699)
    }
}

pub(crate) struct StopPattern {
    pub route: u32,
    pub shape: Option<u32>,
    pub stops: Vec<PatternStop>,
}

impl StopPattern {
    pub fn mirrored(&self) -> Self {
        let stops = self.stops.iter().rev().map(|stop| PatternStop {
            pickup_type: stop.drop_off_type,
            drop_off_type: stop.pickup_type,
            ..*stop
        });
        Self {
            stops: stops.collect(),
            ..*self
        }
    }
}

pub(crate) struct PatternStop {
    pub stop: u32,
    pub pickup_type: u8,
    pub drop_off_type: u8,
    pub shape_distance: Option<f32>,
}

impl PatternStop {
    pub fn allows_boarding(&self) -> bool {
        self.pickup_type != NOT_ALLOWED
    }

    pub fn allows_alighting(&self) -> bool {
        self.drop_off_type != NOT_ALLOWED
    }
}

pub(crate) struct Trip {
    pub pattern: u32,
    pub service: u32,
    pub headsign: Option<Arc<str>>,
    pub first_stop_time: u32,
    pub shift_s: i32,
    pub headway_s: Option<u32>,
}

#[derive(Clone, Copy)]
pub(crate) struct StopTime {
    pub arrival_s: i32,
    pub departure_s: i32,
}

pub(crate) struct Shape {
    pub points: Vec<Coord>,
    pub distances: Option<Vec<f32>>,
}

#[derive(Default)]
pub(crate) struct Service {
    pub calendar: Option<Calendar>,
    pub added: Vec<Date>,
    pub removed: Vec<Date>,
}

pub(crate) struct Calendar {
    pub runs_from_monday: [bool; 7],
    pub start: Date,
    pub end: Date,
}

impl Service {
    pub fn runs_on(&self, date: Date) -> bool {
        if self.removed.contains(&date) {
            return false;
        }
        self.added.contains(&date)
            || self.calendar.as_ref().is_some_and(|calendar| {
                let weekday = date.weekday().to_monday_zero_offset() as usize;
                (calendar.start..=calendar.end).contains(&date)
                    && calendar.runs_from_monday[weekday]
            })
    }
}

pub(crate) struct Transfer {
    pub from: u32,
    pub to: u32,
    pub rule: TransferRule,
}

#[derive(Clone, Copy)]
pub(crate) enum TransferRule {
    VehicleWaits,
    MinimumTime(u32),
    NotPossible,
}

impl Timetable {
    pub fn trip_stop_times(&self, trip: &Trip) -> &[StopTime] {
        let first = trip.first_stop_time as usize;
        &self.stop_times[first..first + self.patterns[trip.pattern as usize].stops.len()]
    }
}
