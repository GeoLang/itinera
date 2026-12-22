use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};

use itinera_graph::{Coord, Graph};
use jiff::civil::{Date, DateTime};

use crate::day_timetable::{DayTimetable, seconds_between, timestamp};
use crate::error::{FeedError, TransitError};
use crate::feed::read_feeds;
use crate::journey::{Journey, JourneyBuilder};
use crate::raptor::{Ends, Search};
use crate::stop_walks::{Place, StopWalks, direct_walk_s};
use crate::timetable::{Feed, Timetable};

pub const DEFAULT_MAX_WALK_S: u32 = 900;
const LONGEST_MAX_WALK_S: u32 = 1800;
const DAYS_IN_CACHE: usize = 4;

#[derive(Debug, Clone)]
pub struct TripRequest {
    pub from: Coord,
    pub to: Coord,
    pub departure: DateTime,
    pub max_walk_s: u32,
}

struct CachedDay {
    date: Date,
    timetable: Arc<OnceLock<DayTimetable>>,
}

pub struct TransitNetwork {
    pub(crate) timetable: Timetable,
    pub(crate) walks: StopWalks,
    days: Mutex<VecDeque<CachedDay>>,
}

pub fn parse_local_time(text: &str) -> Result<DateTime, String> {
    ["%Y-%m-%dT%H:%M", "%Y-%m-%dT%H:%M:%S"]
        .iter()
        .find_map(|format| DateTime::strptime(format, text).ok())
        .ok_or_else(|| {
            format!(
                "invalid departure '{text}', expected a local time without an offset like 2026-12-22T08:30"
            )
        })
}

impl TransitNetwork {
    pub fn load(paths: &[PathBuf], graph: &Graph) -> Result<Self, FeedError> {
        let mut timetable = read_feeds(paths)?;
        let walks = StopWalks::build(&mut timetable, graph)?;
        Ok(Self {
            timetable,
            walks,
            days: Mutex::new(VecDeque::new()),
        })
    }

    #[must_use]
    pub fn feeds(&self) -> &[Feed] {
        &self.timetable.feeds
    }

    #[must_use]
    pub fn time_zone_name(&self) -> &str {
        self.timetable
            .time_zone
            .iana_name()
            .expect("read_feeds looks the time zone up by name")
    }

    pub fn plan(&self, graph: &Graph, request: &TripRequest) -> Result<Vec<Journey>, TransitError> {
        if request.max_walk_s > LONGEST_MAX_WALK_S {
            return Err(TransitError::WalkTooLong {
                requested: request.max_walk_s,
                limit: LONGEST_MAX_WALK_S,
            });
        }
        let snap = |label: &str, coord: Coord| {
            Place::snap(graph, label, coord).map_err(TransitError::OutsideRoadNetwork)
        };
        let origin = snap("origin", request.from)?;
        let destination = snap("destination", request.to)?;
        self.check_service_dates(request.departure.date())?;

        // times skipped when clocks go forward move into the next hour, which is still this date
        let departure = timestamp(&self.timetable.time_zone, request.departure);
        let day = self.day(request.departure.date());
        let day =
            day.get_or_init(|| DayTimetable::build(&self.timetable, request.departure.date()));
        let access = self.walks.stops_within(graph, &origin, request.max_walk_s);
        let egress = self
            .walks
            .stops_within(graph, &destination, request.max_walk_s);
        let journeys = JourneyBuilder {
            search: Search {
                timetable: &self.timetable,
                day,
                walks: &self.walks,
            },
            graph,
            origin: &origin,
            destination: &destination,
            ends: Ends {
                access: &access,
                egress: &egress,
                departure_s: seconds_between(day.start, departure),
                direct_walk_s: direct_walk_s(graph, &origin, &destination, request.max_walk_s),
            },
        }
        .journeys();
        if journeys.is_empty() {
            return Err(TransitError::NoJourney);
        }
        Ok(journeys)
    }

    fn check_service_dates(&self, date: Date) -> Result<(), TransitError> {
        let feeds = &self.timetable.feeds;
        let dates = feeds
            .iter()
            .map(|feed| feed.service_start)
            .min()
            .zip(feeds.iter().map(|feed| feed.service_end).max());
        let (first_date, last_date) = dates.expect("a network has at least one feed");
        if (first_date..=last_date).contains(&date) {
            return Ok(());
        }
        Err(TransitError::OutsideServiceDates {
            date,
            first_date,
            last_date,
        })
    }

    fn day(&self, date: Date) -> Arc<OnceLock<DayTimetable>> {
        let mut days = self.days.lock().expect("no code panics with this lock");
        let cached = days.iter().position(|day| day.date == date);
        let day = cached
            .and_then(|position| days.remove(position))
            .unwrap_or_else(|| CachedDay {
                date,
                timetable: Arc::new(OnceLock::new()),
            });
        let timetable = day.timetable.clone();
        days.push_front(day);
        days.truncate(DAYS_IN_CACHE);
        timetable
    }
}
