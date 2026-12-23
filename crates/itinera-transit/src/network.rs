use std::cmp::Reverse;
use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::SystemTime;

use itinera_core::{ReachedAreas, reached_areas};
use itinera_graph::{Coord, Graph};
use jiff::civil::{Date, DateTime};
use jiff::{Timestamp, ToSpan};

use crate::day_timetable::{DayTimetable, SECONDS_PER_DAY, seconds_between, timestamp};
use crate::error::{FeedError, TransitError};
use crate::feed::read_feeds;
use crate::journey::{Journey, JourneyBuilder};
use crate::live::{LiveMessage, LiveTimes, ServiceAlert, unix_seconds};
use crate::raptor::{Ends, FastestRides, Search};
use crate::stop_walks::{Place, StopWalks, direct_walk_s};
use crate::timetable::{Feed, LeftOutForWheelchair, Timetable};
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
    live: Arc<LiveTimes>,
    timetable: OnceLock<DayTimetable>,
    mirrored: OnceLock<DayTimetable>,
}

impl CachedDay {
    fn new(date: Date, traveller: Traveller, live: Arc<LiveTimes>) -> Self {
        Self {
            date,
            traveller,
            live,
            timetable: OnceLock::new(),
            mirrored: OnceLock::new(),
        }
    }

    fn timetable(&self, timetable: &Timetable) -> &DayTimetable {
        self.timetable
            .get_or_init(|| DayTimetable::build(timetable, self.date, self.traveller, &self.live))
    }
}

#[derive(Default)]
struct Days {
    live: Arc<LiveTimes>,
    cached: VecDeque<Arc<CachedDay>>,
}

pub struct TransitNetwork {
    pub(crate) timetable: Timetable,
    walks: StopWalks,
    walks_in_wheelchair: OnceLock<StopWalks>,
    days: Mutex<Days>,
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
            timetable,
            walks,
            walks_in_wheelchair: OnceLock::new(),
            days: Mutex::default(),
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

    pub fn apply_live(&self, messages: &[&LiveMessage], now: SystemTime) -> Vec<String> {
        let now = Timestamp::from_second(unix_seconds(now))
            .expect("the seconds come from a jiff timestamp");
        let mut live = LiveTimes::default();
        let problems = messages
            .iter()
            .filter_map(|message| {
                let problem = live.add(&self.timetable, message, now).err()?;
                Some(format!("{}: {problem}", message.source))
            })
            .collect();
        let had_live_times = !self.days().live.is_empty();
        if live.is_empty() && !had_live_times {
            return problems;
        }

        let today = now
            .to_zoned_datetime(self.timetable.time_zone.clone())
            .date();
        let live = Arc::new(live);
        let day = CachedDay::new(today, Traveller::OnFoot, live.clone());
        day.timetable(&self.timetable);
        *self.days() = Days {
            live,
            cached: VecDeque::from([Arc::new(day)]),
        };
        problems
    }

    fn days(&self) -> MutexGuard<'_, Days> {
        self.days.lock().expect("no code panics with this lock")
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
        self.check_service_dates(request.departure)?;

        let cached_day = self.day(date, request.traveller);
        let day = cached_day.timetable(&self.timetable);
        let departure_s = seconds_between(
            day.start,
            timestamp(&self.timetable.time_zone, request.departure),
        );
        let latest_s = departure_s + request.max_seconds.cast_signed();
        let search = Search {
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
        self.check_service_dates(local_time)?;

        let first_date = match request.time {
            TripTime::DepartAt(_) | TripTime::DepartWithin { .. } => local_time.date(),
            TripTime::ArriveBy(_) => local_time.date().saturating_sub(1.day()),
        };
        let cached_day = self.day(first_date, request.traveller);
        let day = cached_day.timetable(&self.timetable);
        // times skipped when clocks go forward move into the next hour, which is still this date
        let time_s = seconds_between(day.start, timestamp(&self.timetable.time_zone, local_time));

        let access = walks.walks_to_stops(graph, &origin, request.max_walk_s);
        let egress = walks.walks_from_stops(graph, &destination, request.max_walk_s);
        let search = Search {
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
                let mirrored_day = cached_day.mirrored.get_or_init(|| day.mirrored());
                let mirrored = Search {
                    day: mirrored_day,
                    changes: &walks.mirrored_changes,
                };
                rides_arriving_by(time_s, &search, &mirrored, &ends)
            }
        };

        let builder = JourneyBuilder {
            timetable: &self.timetable,
            live: &cached_day.live,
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

    #[must_use]
    pub fn agency_alerts(&self, time: TripTime, journeys: &[Journey]) -> Vec<Arc<ServiceAlert>> {
        let live = self.days().live.clone();
        if journeys.iter().any(|journey| journey.ride_count() > 0) {
            return live.agency_alerts_for(journeys);
        }
        let start = timestamp(&self.timetable.time_zone, time.local_time());
        let end = match time {
            TripTime::DepartWithin { minutes, .. } => start + i64::from(minutes).minutes(),
            TripTime::DepartAt(_) | TripTime::ArriveBy(_) => start,
        };
        live.agency_alerts_between(start, end)
    }

    fn check_service_dates(&self, local_time: DateTime) -> Result<(), TransitError> {
        let feeds = &self.timetable.feeds;
        let dates = feeds
            .iter()
            .map(|feed| feed.service_start)
            .min()
            .zip(feeds.iter().map(|feed| feed.service_end).max());
        let (first_date, last_date) = dates.expect("a network has at least one feed");
        let last_second = self.timetable.latest_time_s.max(SECONDS_PER_DAY - 1);
        let last_time = last_date
            .at(0, 0, 0, 0)
            .saturating_add(last_second.seconds());
        if (first_date.at(0, 0, 0, 0)..=last_time).contains(&local_time) {
            return Ok(());
        }
        Err(TransitError::OutsideServiceDates {
            date: local_time.date(),
            first_date,
            last_date,
        })
    }

    fn day(&self, date: Date, traveller: Traveller) -> Arc<CachedDay> {
        let mut days = self.days();
        let cached = days
            .cached
            .iter()
            .position(|day| day.date == date && day.traveller == traveller);
        let day = cached
            .and_then(|position| days.cached.remove(position))
            .unwrap_or_else(|| Arc::new(CachedDay::new(date, traveller, days.live.clone())));
        days.cached.push_front(day.clone());
        days.cached.truncate(DAYS_IN_CACHE);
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
