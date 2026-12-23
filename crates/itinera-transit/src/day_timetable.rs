use std::collections::HashMap;
use std::sync::Arc;

use jiff::civil::{Date, DateTime};
use jiff::tz::TimeZone;
use jiff::{Timestamp, ToSpan};

use crate::live::{LiveTimes, LiveTrip};
use crate::timetable::{StopPattern, StopTime, Timetable};
use crate::traveller::Traveller;

pub(crate) const SECONDS_PER_DAY: i32 = 86_400;

pub(crate) struct DayTimetable {
    pub start: Timestamp,
    pub patterns: Vec<Arc<StopPattern>>,
    pub lines: Vec<Line>,
    trips: Vec<TripInLine>,
    stop_times: Vec<StopTime>,
    first_line_at_stop: Vec<u32>,
    lines_at_stop: Vec<LineAtStop>,
}

#[derive(Clone, Copy)]
pub(crate) struct Line {
    pub pattern: u32,
    pub stop_count: usize,
    pub trip_count: usize,
    first_trip: usize,
    first_stop_time: usize,
}

#[derive(Clone, Copy)]
pub(crate) struct LineAtStop {
    pub line: usize,
    pub position: usize,
}

#[derive(Clone, Copy)]
pub(crate) struct TripInLine {
    pub trip: u32,
    pub is_live: bool,
}

struct TripOnDay<'times> {
    trip: TripInLine,
    stop_times: &'times [StopTime],
    shift_s: i32,
}

impl TripOnDay<'_> {
    fn shifted_stop_times(&self) -> impl Iterator<Item = StopTime> {
        self.stop_times.iter().map(|time| StopTime {
            arrival_s: time.arrival_s + self.shift_s,
            departure_s: time.departure_s + self.shift_s,
        })
    }
}

pub(crate) fn timestamp(time_zone: &TimeZone, local_time: DateTime) -> Timestamp {
    time_zone
        .to_ambiguous_timestamp(local_time)
        .compatible()
        .expect("service dates are far from the first and last year of jiff")
}

pub(crate) fn service_start(time_zone: &TimeZone, service_date: Date) -> Timestamp {
    // gtfs times count from 12 hours before noon, which is not midnight when clocks change
    timestamp(time_zone, service_date.at(12, 0, 0, 0)) - 12.hours()
}

pub(crate) fn seconds_between(start: Timestamp, end: Timestamp) -> i32 {
    i32::try_from(end.as_second() - start.as_second())
        .expect("callers pass times a few days or feed service dates apart")
}

impl DayTimetable {
    pub fn build(
        timetable: &Timetable,
        date: Date,
        traveller: Traveller,
        live: &LiveTimes,
    ) -> Self {
        let start = timestamp(&timetable.time_zone, date.at(0, 0, 0, 0));
        let midnight_s = |days: i64| {
            let midnight = date.saturating_add(days.days()).at(0, 0, 0, 0);
            seconds_between(start, timestamp(&timetable.time_zone, midnight))
        };
        let last_departure_s = midnight_s(2).max(midnight_s(1) + SECONDS_PER_DAY);

        let mut patterns = timetable.patterns.clone();
        let mut patterns_with_skipped_stops: HashMap<(u32, &[usize]), usize> = HashMap::new();
        let mut trips_by_pattern: Vec<Vec<TripOnDay>> = Vec::new();
        trips_by_pattern.resize_with(patterns.len(), Vec::new);
        for days in -timetable.days_still_running()..=2 {
            let service_date = date.saturating_add(days.days());
            let service_start_s =
                seconds_between(start, service_start(&timetable.time_zone, service_date));
            let runs: Vec<bool> = timetable
                .services
                .iter()
                .map(|service| service.runs_on(service_date))
                .collect();
            for (trip_index, trip) in (0..).zip(&timetable.trips) {
                if !runs[trip.service as usize] || !traveller.can_use(trip.wheelchair_access) {
                    continue;
                }
                let live_trip = live.trips.get(&(trip_index, service_date));
                let (stop_times, skipped_stops, shift_s) = match live_trip {
                    Some(LiveTrip::Cancelled) => continue,
                    Some(LiveTrip::Running {
                        stop_times,
                        skipped_stops,
                    }) => (
                        stop_times.as_slice(),
                        skipped_stops.as_slice(),
                        service_start_s,
                    ),
                    None => (
                        timetable.trip_stop_times(trip),
                        [].as_slice(),
                        service_start_s + trip.shift_s,
                    ),
                };
                let first_departure_s = stop_times[0].departure_s + shift_s;
                let last_arrival_s = stop_times[stop_times.len() - 1].arrival_s + shift_s;
                if last_arrival_s < 0 || first_departure_s > last_departure_s {
                    continue;
                }
                let pattern = if skipped_stops.is_empty() {
                    trip.pattern as usize
                } else {
                    *patterns_with_skipped_stops
                        .entry((trip.pattern, skipped_stops))
                        .or_insert_with(|| {
                            let scheduled = &timetable.patterns[trip.pattern as usize];
                            patterns.push(Arc::new(scheduled.with_skipped(skipped_stops)));
                            trips_by_pattern.push(Vec::new());
                            patterns.len() - 1
                        })
                };
                trips_by_pattern[pattern].push(TripOnDay {
                    trip: TripInLine {
                        trip: trip_index,
                        is_live: live_trip.is_some(),
                    },
                    stop_times,
                    shift_s,
                });
            }
        }

        let mut day = Self {
            start,
            patterns,
            lines: Vec::new(),
            trips: Vec::new(),
            stop_times: Vec::new(),
            first_line_at_stop: Vec::new(),
            lines_at_stop: Vec::new(),
        };
        for (pattern, trips) in (0..).zip(trips_by_pattern) {
            for line in lines_without_overtaking(trips) {
                day.add_line(pattern, &line);
            }
        }
        day.index_lines_at_stops(timetable.stops.len());
        day
    }

    pub fn mirrored(&self) -> Self {
        let mut mirrored = Self {
            start: self.start,
            patterns: self
                .patterns
                .iter()
                .map(|pattern| Arc::new(pattern.mirrored()))
                .collect(),
            lines: self.lines.clone(),
            trips: Vec::with_capacity(self.trips.len()),
            stop_times: Vec::with_capacity(self.stop_times.len()),
            first_line_at_stop: Vec::new(),
            lines_at_stop: Vec::new(),
        };
        for line in &self.lines {
            let trips = &self.trips[line.first_trip..][..line.trip_count];
            mirrored.trips.extend(trips.iter().rev());
            let stop_times =
                &self.stop_times[line.first_stop_time..][..line.trip_count * line.stop_count];
            let negated = stop_times.iter().rev().map(|time| StopTime {
                arrival_s: -time.departure_s,
                departure_s: -time.arrival_s,
            });
            mirrored.stop_times.extend(negated);
        }
        mirrored.index_lines_at_stops(self.stop_count());
        mirrored
    }

    pub fn stop_count(&self) -> usize {
        self.first_line_at_stop.len() - 1
    }

    fn add_line(&mut self, pattern: u32, trips: &[TripOnDay]) {
        self.lines.push(Line {
            pattern,
            stop_count: self.patterns[pattern as usize].stops.len(),
            trip_count: trips.len(),
            first_trip: self.trips.len(),
            first_stop_time: self.stop_times.len(),
        });
        for trip in trips {
            self.trips.push(trip.trip);
            self.stop_times.extend(trip.shifted_stop_times());
        }
    }

    fn index_lines_at_stops(&mut self, stop_count: usize) {
        let mut lines_at: Vec<Vec<LineAtStop>> = vec![Vec::new(); stop_count];
        for (line_index, line) in self.lines.iter().enumerate() {
            let pattern = &self.patterns[line.pattern as usize];
            for (position, pattern_stop) in pattern.stops.iter().enumerate() {
                lines_at[pattern_stop.stop as usize].push(LineAtStop {
                    line: line_index,
                    position,
                });
            }
        }
        self.first_line_at_stop.push(0);
        for lines in lines_at {
            self.lines_at_stop.extend(lines);
            self.first_line_at_stop
                .push(u32::try_from(self.lines_at_stop.len()).expect("fewer than 2^32 line stops"));
        }
    }

    pub fn lines_at(&self, stop: usize) -> &[LineAtStop] {
        let range =
            self.first_line_at_stop[stop] as usize..self.first_line_at_stop[stop + 1] as usize;
        &self.lines_at_stop[range]
    }

    pub fn stop_time(&self, line: usize, trip: usize, position: usize) -> StopTime {
        let line = &self.lines[line];
        self.stop_times[line.first_stop_time + trip * line.stop_count + position]
    }

    pub fn trip(&self, line: usize, trip: usize) -> TripInLine {
        self.trips[self.lines[line].first_trip + trip]
    }

    pub fn first_trip_leaving(&self, line: usize, position: usize, ready_s: i32) -> Option<usize> {
        let (mut left, mut right) = (0, self.lines[line].trip_count);
        while left < right {
            let middle = usize::midpoint(left, right);
            if self.stop_time(line, middle, position).departure_s < ready_s {
                left = middle + 1;
            } else {
                right = middle;
            }
        }
        (left < self.lines[line].trip_count).then_some(left)
    }
}

fn lines_without_overtaking(mut trips: Vec<TripOnDay>) -> Vec<Vec<TripOnDay>> {
    trips.sort_by_cached_key(|trip| {
        trip.shifted_stop_times()
            .next()
            .map(|time| (time.departure_s, time.arrival_s))
    });
    let mut lines: Vec<Vec<TripOnDay>> = Vec::new();
    for trip in trips {
        let never_overtakes = |line: &&mut Vec<TripOnDay>| {
            line.last().is_some_and(|earlier| {
                earlier
                    .shifted_stop_times()
                    .zip(trip.shifted_stop_times())
                    .all(|(earlier, later)| {
                        earlier.arrival_s <= later.arrival_s
                            && earlier.departure_s <= later.departure_s
                    })
            })
        };
        match lines.iter_mut().find(never_overtakes) {
            Some(line) => line.push(trip),
            None => lines.push(vec![trip]),
        }
    }
    lines
}
