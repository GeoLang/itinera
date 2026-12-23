use std::cmp::Reverse;
use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};

use itinera_core::{ReachedAreas, reached_areas};
use itinera_graph::{Coord, Graph};
use jiff::ToSpan;
use jiff::civil::{Date, DateTime};

use crate::day_timetable::{DayTimetable, SECONDS_PER_DAY, seconds_between, timestamp};
use crate::error::{FeedError, TransitError};
use crate::feed::read_feeds;
use crate::journey::{Journey, JourneyBuilder};
use crate::raptor::{Ends, FastestRides, Search};
use crate::stop_walks::{Place, StopWalks, direct_walk_s};
use crate::timetable::{Feed, LeftOutForWheelchair, StopPattern, Timetable};
use crate::traveller::Traveller;

pub const DEFAULT_MAX_WALK_S: u32 = 900;
const LONGEST_MAX_WALK_S: u32 = 1800;
const LONGEST_WINDOW_MINUTES: u32 = 120;
const LONGEST_ISOCHRONE_S: u32 = 7200;
const DAYS_IN_CACHE: usize = 4;

#[derive(Debug, Clone)]
pub struct TripRequest {
    pub from: Coord,
    pub to: Coord,
    pub time: TripTime,
    pub max_walk_s: u32,
    pub traveller: Traveller,
}

pub struct TransitIsochroneRequest {
    pub from: Coord,
    pub departure: DateTime,
    pub max_seconds: u32,
    pub max_walk_s: u32,
    pub traveller: Traveller,
}

pub struct TransitIsochrone {
    pub stops_reached_by_vehicle: usize,
    pub on_foot: ReachedAreas,
}

#[derive(Debug, Clone, Copy)]
pub enum TripTime {
    DepartAt(DateTime),
    DepartWithin { from: DateTime, minutes: u32 },
    ArriveBy(DateTime),
}

impl TripTime {
    fn local_time(self) -> DateTime {
        match self {
            Self::DepartAt(time) | Self::DepartWithin { from: time, .. } | Self::ArriveBy(time) => {
                time
            }
        }
    }
}

struct CachedDay {
    date: Date,
    traveller: Traveller,
    timetable: OnceLock<DayTimetable>,
    mirrored: OnceLock<DayTimetable>,
}

pub struct TransitNetwork {
    pub(crate) timetable: Timetable,
    walks: StopWalks,
    walks_in_wheelchair: OnceLock<StopWalks>,
    mirrored_patterns: Vec<StopPattern>,
    days: Mutex<VecDeque<Arc<CachedDay>>>,
}

pub fn parse_local_time(text: &str) -> Result<DateTime, String> {
    ["%Y-%m-%dT%H:%M", "%Y-%m-%dT%H:%M:%S"]
        .iter()
        .find_map(|format| DateTime::strptime(format, text).ok())
        .ok_or_else(|| {
            format!(
                "invalid time '{text}', expected a local time without an offset like 2026-12-22T08:30"
            )
        })
}

impl TransitNetwork {
    pub fn load(paths: &[PathBuf], graph: &Graph) -> Result<Self, FeedError> {
        let mut timetable = read_feeds(paths)?;
        let walks = StopWalks::build(&timetable, graph, Traveller::OnFoot);
        count_stops_outside_road_network(&mut timetable, &walks)?;
        Ok(Self {
            mirrored_patterns: timetable
                .patterns
                .iter()
                .map(StopPattern::mirrored)
                .collect(),
            timetable,
            walks,
            walks_in_wheelchair: OnceLock::new(),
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

    #[must_use]
    pub fn left_out_for_wheelchair(&self) -> LeftOutForWheelchair {
        self.feeds()
            .iter()
            .map(|feed| feed.left_out_for_wheelchair)
            .fold(LeftOutForWheelchair::default(), |sum, feed| sum + feed)
    }

    pub(crate) fn walks_of(&self, graph: &Graph, traveller: Traveller) -> &StopWalks {
        match traveller {
            Traveller::OnFoot => &self.walks,
            Traveller::InWheelchair => self
                .walks_in_wheelchair
                .get_or_init(|| StopWalks::build(&self.timetable, graph, traveller)),
        }
    }

    pub fn isochrone(
        &self,
        graph: &Graph,
        request: &TransitIsochroneRequest,
    ) -> Result<TransitIsochrone, TransitError> {
        check_max_walk(request.max_walk_s)?;
        if !(1..=LONGEST_ISOCHRONE_S).contains(&request.max_seconds) {
            return Err(TransitError::IsochroneTimeOutOfRange {
                requested: request.max_seconds,
                limit: LONGEST_ISOCHRONE_S,
            });
        }
        let walks = self.walks_of(graph, request.traveller);
        let origin = Place::snap(graph, "origin", request.from, &walks.profile)
            .map_err(TransitError::OutsideRoadNetwork)?;
        let date = request.departure.date();
        self.check_service_dates(date)?;

        let cached_day = self.day(date, request.traveller);
        let day = cached_day
            .timetable
            .get_or_init(|| DayTimetable::build(&self.timetable, date, request.traveller));
        let departure_s = seconds_between(
            day.start,
            timestamp(&self.timetable.time_zone, request.departure),
        );
        let latest_s = departure_s + request.max_seconds.cast_signed();
        let search = Search {
            patterns: &self.timetable.patterns,
            day,
            changes: &walks.changes,
        };
        let access = walks.walks_to_stops(graph, &origin, request.max_walk_s);
        let walk_left_s: HashMap<u32, u32> = search
            .earliest_arrivals(&access, departure_s, latest_s)
            .into_iter()
            .filter(|reached| {
                let stop = &self.timetable.stops[reached.stop as usize];
                request.traveller.can_use(stop.wheelchair_access)
            })
            .map(|reached| {
                let left_s = (latest_s - reached.arrival_s).cast_unsigned();
                (reached.stop, left_s.min(request.max_walk_s))
            })
            .collect();

        let from_the_origin =
            origin.walk_start(f64::from(request.max_seconds.min(request.max_walk_s)));
        let starts: Vec<_> = std::iter::once(from_the_origin)
            .chain(walks.walk_starts_at_doors(&walk_left_s))
            .collect();
        Ok(TransitIsochrone {
            stops_reached_by_vehicle: walk_left_s.len(),
            on_foot: reached_areas(graph, &starts, &walks.profile),
        })
    }

    pub fn plan(&self, graph: &Graph, request: &TripRequest) -> Result<Vec<Journey>, TransitError> {
        check_max_walk(request.max_walk_s)?;
        if let TripTime::DepartWithin { minutes, .. } = request.time
            && !(1..=LONGEST_WINDOW_MINUTES).contains(&minutes)
        {
            return Err(TransitError::WindowOutOfRange {
                requested: minutes,
                limit: LONGEST_WINDOW_MINUTES,
            });
        }
        let walks = self.walks_of(graph, request.traveller);
        let snap = |label: &str, coord: Coord| {
            Place::snap(graph, label, coord, &walks.profile)
                .map_err(TransitError::OutsideRoadNetwork)
        };
        let origin = snap("origin", request.from)?;
        let destination = snap("destination", request.to)?;
        let local_time = request.time.local_time();
        self.check_service_dates(local_time.date())?;

        let first_date = match request.time {
            TripTime::DepartAt(_) | TripTime::DepartWithin { .. } => local_time.date(),
            TripTime::ArriveBy(_) => local_time.date().saturating_sub(1.day()),
        };
        let cached_day = self.day(first_date, request.traveller);
        let day = cached_day
            .timetable
            .get_or_init(|| DayTimetable::build(&self.timetable, first_date, request.traveller));
        // times skipped when clocks go forward move into the next hour, which is still this date
        let time_s = seconds_between(day.start, timestamp(&self.timetable.time_zone, local_time));

        let access = walks.walks_to_stops(graph, &origin, request.max_walk_s);
        let egress = walks.walks_from_stops(graph, &destination, request.max_walk_s);
        let search = Search {
            patterns: &self.timetable.patterns,
            day,
            changes: &walks.changes,
        };
        let ends = Ends {
            access: &access,
            egress: &egress,
            direct_walk_s: direct_walk_s(
                graph,
                &origin,
                &destination,
                request.max_walk_s,
                &walks.profile,
            ),
            departure_s: time_s,
            latest_arrival_s: time_s + SECONDS_PER_DAY,
        };
        let fastest = match request.time {
            TripTime::DepartAt(_) => search.fastest_rides(&ends),
            TripTime::DepartWithin { minutes, .. } => {
                search.fastest_rides_in_window(&ends, minutes.cast_signed() * 60)
            }
            TripTime::ArriveBy(_) => {
                let mirrored_day = cached_day
                    .mirrored
                    .get_or_init(|| day.mirrored(&self.mirrored_patterns));
                let mirrored = Search {
                    patterns: &self.mirrored_patterns,
                    day: mirrored_day,
                    changes: &walks.mirrored_changes,
                };
                rides_arriving_by(time_s, &search, &mirrored, &ends)
            }
        };

        let builder = JourneyBuilder {
            timetable: &self.timetable,
            walks,
            search,
            graph,
            origin: &origin,
            destination: &destination,
            access: &access,
            egress: &egress,
        };
        let mut journeys: Vec<Journey> = fastest
            .into_iter()
            .map(|fastest| builder.journey(fastest))
            .collect();
        journeys.extend(ends.direct_walk_s.map(|walk_s| {
            let departure_s = match request.time {
                TripTime::ArriveBy(_) => time_s - walk_s.cast_signed(),
                TripTime::DepartAt(_) | TripTime::DepartWithin { .. } => time_s,
            };
            builder.walk_all_the_way(departure_s, walk_s)
        }));
        match request.time {
            TripTime::ArriveBy(_) => {
                journeys.sort_by_key(|journey| Reverse(journey.departure.timestamp()));
            }
            TripTime::DepartAt(_) | TripTime::DepartWithin { .. } => {
                journeys.sort_by_key(|journey| {
                    (journey.arrival.timestamp(), journey.departure.timestamp())
                });
            }
        }
        if journeys.is_empty() {
            let reason = match request.time {
                TripTime::DepartAt(_) => TransitError::NoJourney,
                TripTime::DepartWithin { minutes, .. } => {
                    TransitError::NoJourneyInWindow { minutes }
                }
                TripTime::ArriveBy(_) => TransitError::NoJourneyBeforeArrival,
            };
            return Err(match request.traveller {
                Traveller::OnFoot => reason,
                Traveller::InWheelchair => TransitError::NoWheelchairJourney {
                    reason: Box::new(reason),
                    left_out: self.left_out_for_wheelchair(),
                },
            });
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

    fn day(&self, date: Date, traveller: Traveller) -> Arc<CachedDay> {
        let mut days = self.days.lock().expect("no code panics with this lock");
        let cached = days
            .iter()
            .position(|day| day.date == date && day.traveller == traveller);
        let day = cached
            .and_then(|position| days.remove(position))
            .unwrap_or_else(|| {
                Arc::new(CachedDay {
                    date,
                    traveller,
                    timetable: OnceLock::new(),
                    mirrored: OnceLock::new(),
                })
            });
        days.push_front(day.clone());
        days.truncate(DAYS_IN_CACHE);
        day
    }
}

fn count_stops_outside_road_network(
    timetable: &mut Timetable,
    walks: &StopWalks,
) -> Result<(), FeedError> {
    let with_a_door = walks.stops_with_a_door();
    for (stop_index, stop) in (0..).zip(&timetable.stops) {
        if !with_a_door.contains(&stop_index) {
            timetable.feeds[stop.feed].stops_outside_road_network += 1;
        }
    }
    for feed in &timetable.feeds {
        if feed.stops_outside_road_network == feed.stops {
            return Err(FeedError::OutsideRoadNetwork {
                feed: feed.file.clone(),
            });
        }
    }
    Ok(())
}

fn check_max_walk(max_walk_s: u32) -> Result<(), TransitError> {
    if max_walk_s > LONGEST_MAX_WALK_S {
        return Err(TransitError::WalkTooLong {
            requested: max_walk_s,
            limit: LONGEST_MAX_WALK_S,
        });
    }
    Ok(())
}

pub(crate) fn rides_arriving_by(
    arrival_s: i32,
    search: &Search,
    mirrored: &Search,
    ends: &Ends,
) -> Vec<FastestRides> {
    let backwards = Ends {
        access: ends.egress,
        egress: ends.access,
        departure_s: -arrival_s,
        latest_arrival_s: SECONDS_PER_DAY - arrival_s,
        ..*ends
    };
    mirrored
        .fastest_rides(&backwards)
        .iter()
        .map(|latest| {
            let forwards = Ends {
                departure_s: -latest.arrival_s,
                latest_arrival_s: arrival_s,
                ..*ends
            };
            search
                .fastest_rides(&forwards)
                .into_iter()
                .next()
                .expect("the mirrored search found rides from this departure to this arrival")
        })
        .collect()
}
