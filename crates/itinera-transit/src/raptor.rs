use std::collections::BTreeMap;

use crate::day_timetable::DayTimetable;
use crate::stop_walks::{Changes, StopWalk};
use crate::timetable::StopPattern;

const NEVER: i32 = i32::MAX;

#[derive(Clone, Copy)]
pub(crate) struct Ride {
    pub line: usize,
    pub trip: usize,
    pub board: usize,
    pub alight: usize,
}

pub(crate) struct FastestRides {
    pub departure_s: i32,
    pub arrival_s: i32,
    pub rides: Vec<Ride>,
}

pub(crate) struct StopArrival {
    pub stop: u32,
    pub arrival_s: i32,
}

#[derive(Clone, Copy)]
pub(crate) struct Search<'network> {
    pub patterns: &'network [StopPattern],
    pub day: &'network DayTimetable,
    pub changes: &'network Changes,
}

#[derive(Clone, Copy)]
pub(crate) struct Ends<'request> {
    pub access: &'request [StopWalk],
    pub egress: &'request [StopWalk],
    pub direct_walk_s: Option<u32>,
    pub departure_s: i32,
    pub latest_arrival_s: i32,
}

struct Round {
    earliest_arrival_s: Vec<i32>,
    earliest_ready_s: Vec<i32>,
    earliest_at_destination_s: i32,
    rides: Vec<Option<Ride>>,
    changed_from: Vec<Option<u32>>,
}

impl Round {
    fn before_the_first_ride(stop_count: usize) -> Self {
        Self {
            earliest_arrival_s: vec![NEVER; stop_count],
            earliest_ready_s: vec![NEVER; stop_count],
            earliest_at_destination_s: NEVER,
            rides: vec![None; stop_count],
            changed_from: vec![None; stop_count],
        }
    }

    fn with_one_more_ride(&self) -> Self {
        let stop_count = self.rides.len();
        Self {
            earliest_arrival_s: self.earliest_arrival_s.clone(),
            earliest_ready_s: self.earliest_ready_s.clone(),
            ..Self::before_the_first_ride(stop_count)
        }
    }
}

fn lower_in_each(rounds: &mut [Round], time_in: impl Fn(&mut Round) -> &mut i32, earlier_s: i32) {
    for round in rounds {
        let time_s = time_in(round);
        if *time_s <= earlier_s {
            break;
        }
        *time_s = earlier_s;
    }
}

struct SearchedDepartures {
    rounds: Vec<Round>,
    egress_s: Vec<Option<i32>>,
    can_board: Vec<bool>,
    is_reached: Vec<bool>,
}

impl SearchedDepartures {
    fn none(stop_count: usize, egress: &[StopWalk]) -> Self {
        let mut egress_s = vec![None; stop_count];
        for walk in egress {
            egress_s[walk.stop as usize] = Some(walk.walk_s.cast_signed());
        }
        Self {
            rounds: vec![Round::before_the_first_ride(stop_count)],
            egress_s,
            can_board: vec![false; stop_count],
            is_reached: vec![false; stop_count],
        }
    }
}

impl Search<'_> {
    pub fn fastest_rides(&self, ends: &Ends) -> Vec<FastestRides> {
        let mut searched = SearchedDepartures::none(self.day.stop_count(), ends.egress);
        self.add_departure(ends, &mut searched)
    }

    pub fn fastest_rides_in_window(&self, ends: &Ends, window_s: i32) -> Vec<FastestRides> {
        let mut searched = SearchedDepartures::none(self.day.stop_count(), ends.egress);
        let after_the_window = Ends {
            departure_s: ends.departure_s + window_s + 1,
            ..*ends
        };
        self.add_departure(&after_the_window, &mut searched);
        self.departures_in_window(ends, window_s)
            .iter()
            .rev()
            .flat_map(|(&departure_s, access)| {
                let departure = Ends {
                    departure_s,
                    access,
                    ..*ends
                };
                self.add_departure(&departure, &mut searched)
            })
            .collect()
    }

    pub fn earliest_arrivals(
        &self,
        access: &[StopWalk],
        departure_s: i32,
        latest_arrival_s: i32,
    ) -> Vec<StopArrival> {
        let ends = Ends {
            access,
            egress: &[],
            direct_walk_s: None,
            departure_s,
            latest_arrival_s,
        };
        let mut searched = SearchedDepartures::none(self.day.stop_count(), ends.egress);
        self.add_departure(&ends, &mut searched);
        let last_round = &searched.rounds[searched.rounds.len() - 1];
        (0..)
            .zip(&last_round.earliest_arrival_s)
            .filter(|&(_, &arrival_s)| arrival_s != NEVER)
            .map(|(stop, &arrival_s)| StopArrival { stop, arrival_s })
            .collect()
    }

    fn departures_in_window(&self, ends: &Ends, window_s: i32) -> BTreeMap<i32, Vec<StopWalk>> {
        let mut departures: BTreeMap<i32, Vec<StopWalk>> = BTreeMap::new();
        for walk in ends.access {
            let walk_s = walk.walk_s.cast_signed();
            let first_s = ends.departure_s + walk_s;
            for at_stop in self.day.lines_at(walk.stop as usize) {
                let line = &self.day.lines[at_stop.line];
                let stops = &self.patterns[line.pattern as usize].stops;
                if !stops[at_stop.position].allows_boarding() {
                    continue;
                }
                let first_trip =
                    self.day
                        .first_trip_leaving(at_stop.line, at_stop.position, first_s);
                for trip in first_trip
                    .into_iter()
                    .flat_map(|trip| trip..line.trip_count)
                {
                    let leaves_s = self
                        .day
                        .stop_time(at_stop.line, trip, at_stop.position)
                        .departure_s;
                    if leaves_s > first_s + window_s {
                        break;
                    }
                    departures.entry(leaves_s - walk_s).or_default().push(*walk);
                }
            }
        }
        departures
    }

    fn add_departure(&self, ends: &Ends, searched: &mut SearchedDepartures) -> Vec<FastestRides> {
        let SearchedDepartures {
            rounds,
            egress_s,
            can_board,
            is_reached,
        } = searched;
        let mut stops_to_board: Vec<u32> = Vec::new();
        for walk in ends.access {
            let ready_s = ends.departure_s + walk.walk_s.cast_signed();
            let stop = walk.stop as usize;
            lower_in_each(rounds, |round| &mut round.earliest_ready_s[stop], ready_s);
            can_board[stop] = true;
            stops_to_board.push(walk.stop);
        }

        let latest_s = ends.latest_arrival_s + 1;
        let mut destination_s = ends.direct_walk_s.map_or(latest_s, |walk_s| {
            latest_s.min(ends.departure_s + walk_s.cast_signed())
        });
        let mut found = Vec::new();
        let mut ride_count = 0;

        while !stops_to_board.is_empty() {
            ride_count += 1;
            if rounds.len() == ride_count {
                rounds.push(rounds[ride_count - 1].with_one_more_ride());
            }
            let (earlier_rounds, rounds_from_this) = rounds.split_at_mut(ride_count);
            let ready_to_board_s = &earlier_rounds[ride_count - 1].earliest_ready_s;
            destination_s = destination_s.min(rounds_from_this[0].earliest_at_destination_s);

            let mut reached: Vec<u32> = Vec::new();
            let mut last_stop = None;
            for (line, first_position) in self.lines_to_scan(&stops_to_board) {
                let pattern = &self.patterns[self.day.lines[line].pattern as usize];
                let mut riding: Option<(usize, usize)> = None;
                for (position, pattern_stop) in
                    pattern.stops.iter().enumerate().skip(first_position)
                {
                    let stop = pattern_stop.stop as usize;
                    if let Some((trip, board)) = riding
                        && pattern_stop.allows_alighting()
                    {
                        let arrival_s = self.day.stop_time(line, trip, position).arrival_s;
                        if arrival_s < rounds_from_this[0].earliest_arrival_s[stop]
                            && arrival_s < destination_s
                        {
                            lower_in_each(
                                rounds_from_this,
                                |round| &mut round.earliest_arrival_s[stop],
                                arrival_s,
                            );
                            if !is_reached[stop] {
                                is_reached[stop] = true;
                                reached.push(pattern_stop.stop);
                            }
                            rounds_from_this[0].rides[stop] = Some(Ride {
                                line,
                                trip,
                                board,
                                alight: position,
                            });
                            if let Some(walk_s) = egress_s[stop]
                                && arrival_s + walk_s < destination_s
                            {
                                destination_s = arrival_s + walk_s;
                                last_stop = Some(stop);
                            }
                        }
                    }
                    if pattern_stop.allows_boarding()
                        && can_board[stop]
                        && let Some(trip) =
                            self.day
                                .first_trip_leaving(line, position, ready_to_board_s[stop])
                        && riding.is_none_or(|(riding_trip, _)| trip < riding_trip)
                    {
                        riding = Some((trip, position));
                    }
                }
            }

            for stop in stops_to_board.drain(..) {
                can_board[stop as usize] = false;
            }
            for &from in &reached {
                let arrival_s = rounds_from_this[0].earliest_arrival_s[from as usize];
                for change in self.changes.leaving(from as usize) {
                    let to = change.to as usize;
                    let ready_s = arrival_s + change.ready_after_s.cast_signed();
                    if ready_s < rounds_from_this[0].earliest_ready_s[to] && ready_s < destination_s
                    {
                        lower_in_each(
                            rounds_from_this,
                            |round| &mut round.earliest_ready_s[to],
                            ready_s,
                        );
                        if !can_board[to] {
                            can_board[to] = true;
                            stops_to_board.push(change.to);
                        }
                        rounds_from_this[0].changed_from[to] = Some(from);
                    }
                }
            }
            for stop in reached {
                is_reached[stop as usize] = false;
            }
            if let Some(last_stop) = last_stop {
                rounds_from_this[0].earliest_at_destination_s = destination_s;
                found.push(FastestRides {
                    departure_s: ends.departure_s,
                    arrival_s: destination_s,
                    rides: self.rides_to(&rounds[..=ride_count], last_stop),
                });
            }
        }
        found
    }

    fn lines_to_scan(&self, stops: &[u32]) -> BTreeMap<usize, usize> {
        let mut first_positions = BTreeMap::new();
        for &stop in stops {
            for at_stop in self.day.lines_at(stop as usize) {
                let first_position = first_positions
                    .entry(at_stop.line)
                    .or_insert(at_stop.position);
                *first_position = at_stop.position.min(*first_position);
            }
        }
        first_positions
    }

    fn rides_to(&self, rounds: &[Round], last_stop: usize) -> Vec<Ride> {
        let mut rides = Vec::with_capacity(rounds.len() - 1);
        let mut alighted_at = Some(last_stop);
        for pair in rounds.windows(2).rev() {
            let (previous, round) = (&pair[0], &pair[1]);
            let stop = alighted_at.expect("a round before the first ride has no change");
            let ride = round.rides[stop].expect("the stop was reached in this round");
            let pattern = &self.patterns[self.day.lines[ride.line].pattern as usize];
            let boarded_at = pattern.stops[ride.board].stop as usize;
            alighted_at = previous.changed_from[boarded_at].map(|stop| stop as usize);
            rides.push(ride);
        }
        rides.reverse();
        rides
    }
}
