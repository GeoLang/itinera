use std::collections::BTreeMap;

use crate::day_timetable::{DayTimetable, SECONDS_PER_DAY};
use crate::stop_walks::{StopWalk, StopWalks};
use crate::timetable::Timetable;

#[derive(Clone, Copy)]
pub(crate) struct Ride {
    pub line: usize,
    pub trip: usize,
    pub board: usize,
    pub alight: usize,
}

pub(crate) struct Search<'network> {
    pub timetable: &'network Timetable,
    pub day: &'network DayTimetable,
    pub walks: &'network StopWalks,
}

pub(crate) struct Ends<'request> {
    pub access: &'request [StopWalk],
    pub egress: &'request [StopWalk],
    pub departure_s: i32,
    pub direct_walk_s: Option<u32>,
}

#[derive(Clone, Copy)]
struct ReadyToBoard {
    ready_s: i32,
    changed_from: Option<u32>,
}

struct Round {
    ready: Vec<Option<ReadyToBoard>>,
    rides: Vec<Option<Ride>>,
}

impl Round {
    fn new(stop_count: usize) -> Self {
        Self {
            ready: vec![None; stop_count],
            rides: vec![None; stop_count],
        }
    }
}

impl Search<'_> {
    pub fn fastest_rides(&self, ends: &Ends) -> Vec<Vec<Ride>> {
        let stop_count = self.timetable.stops.len();
        let mut egress_s: Vec<Option<i32>> = vec![None; stop_count];
        for walk in ends.egress {
            egress_s[walk.stop as usize] = Some(walk.walk_s.cast_signed());
        }

        let mut first_round = Round::new(stop_count);
        let mut earliest_ready_s = vec![i32::MAX; stop_count];
        let mut stops_to_board: Vec<u32> = Vec::new();
        for walk in ends.access {
            let ready_s = ends.departure_s + walk.walk_s.cast_signed();
            earliest_ready_s[walk.stop as usize] = ready_s;
            first_round.ready[walk.stop as usize] = Some(ReadyToBoard {
                ready_s,
                changed_from: None,
            });
            stops_to_board.push(walk.stop);
        }

        let mut rounds = vec![first_round];
        let mut earliest_arrival_s = vec![i32::MAX; stop_count];
        let latest_s = ends.departure_s + SECONDS_PER_DAY + 1;
        let mut destination_s = ends.direct_walk_s.map_or(latest_s, |walk_s| {
            latest_s.min(ends.departure_s + walk_s.cast_signed())
        });
        let mut found = Vec::new();

        while !stops_to_board.is_empty() {
            let mut round = Round::new(stop_count);
            let boarding = &rounds[rounds.len() - 1].ready;
            let mut reached: Vec<u32> = Vec::new();
            let mut last_stop = None;
            for (line, first_position) in self.lines_to_scan(&stops_to_board) {
                let pattern = &self.timetable.patterns[self.day.lines[line].pattern as usize];
                let mut riding: Option<(usize, usize)> = None;
                for (position, pattern_stop) in
                    pattern.stops.iter().enumerate().skip(first_position)
                {
                    let stop = pattern_stop.stop as usize;
                    if let Some((trip, board)) = riding
                        && pattern_stop.allows_alighting()
                    {
                        let arrival_s = self.day.stop_time(line, trip, position).arrival_s;
                        if arrival_s < earliest_arrival_s[stop] && arrival_s < destination_s {
                            earliest_arrival_s[stop] = arrival_s;
                            if round.rides[stop].is_none() {
                                reached.push(pattern_stop.stop);
                            }
                            round.rides[stop] = Some(Ride {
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
                        && let Some(ReadyToBoard { ready_s, .. }) = boarding[stop]
                        && let Some(trip) = self.day.first_trip_leaving(line, position, ready_s)
                        && riding.is_none_or(|(riding_trip, _)| trip < riding_trip)
                    {
                        riding = Some((trip, position));
                    }
                }
            }

            stops_to_board.clear();
            for &from in &reached {
                let arrival_s = earliest_arrival_s[from as usize];
                for change in self.walks.changes_from(from as usize) {
                    let to = change.to as usize;
                    let ready_s = arrival_s + change.ready_after_s.cast_signed();
                    if ready_s < earliest_ready_s[to] && ready_s < destination_s {
                        earliest_ready_s[to] = ready_s;
                        if round.ready[to].is_none() {
                            stops_to_board.push(change.to);
                        }
                        round.ready[to] = Some(ReadyToBoard {
                            ready_s,
                            changed_from: Some(from),
                        });
                    }
                }
            }
            rounds.push(round);
            if let Some(last_stop) = last_stop {
                found.push(self.rides_to(&rounds, last_stop));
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
            let pattern = &self.timetable.patterns[self.day.lines[ride.line].pattern as usize];
            let boarded_at = pattern.stops[ride.board].stop as usize;
            alighted_at = previous.ready[boarded_at]
                .expect("the ride was boarded in this round")
                .changed_from
                .map(|stop| stop as usize);
            rides.push(ride);
        }
        rides.reverse();
        rides
    }
}
