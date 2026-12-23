use std::collections::{BTreeMap, HashMap, HashSet};
use std::num::NonZeroUsize;

use itinera_core::{Route, TimedStart, TravelTimeTargets, astar};
use itinera_graph::{Coord, Graph, RoadPoint, SpeedProfile};

use crate::error::FeedError;
use crate::timetable::{
    Entrance, StationWalk, StopBehindDoor, StreetAccess, Timetable, TransferRule,
};

const LONGEST_CHANGE_WALK_S: u32 = 600;
const CHANGE_S: u32 = 60;
// toronto's pathways.txt has a 90th percentile of 128 s between two platforms of one station
const SHORTEST_STATION_WALK_S: u32 = 120;

pub(crate) fn walking_s(metres: f64) -> f64 {
    const WALKING_KMH: f64 = 5.0;
    metres * 3.6 / WALKING_KMH
}

pub(crate) struct Place {
    pub coord: Coord,
    road_point: RoadPoint,
    metres_to_road: f64,
}

impl Place {
    pub fn snap(graph: &Graph, label: &str, coord: Coord) -> Result<Self, String> {
        let road_point = graph.snap_within_coverage(label, coord, &SpeedProfile::pedestrian())?;
        Ok(Self {
            coord,
            metres_to_road: coord.distance_to(graph.road_point_coord(&road_point)),
            road_point,
        })
    }

    fn seconds_to_road(&self) -> f64 {
        walking_s(self.metres_to_road)
    }

    pub fn walk_start(&self, seconds_left: f64) -> TimedStart {
        TimedStart {
            road_point: self.road_point.clone(),
            seconds_left: seconds_left - self.seconds_to_road().round(),
        }
    }

    pub fn path_to(&self, graph: &Graph, end: &Self) -> Route {
        let mut path = astar(
            graph,
            self.road_point.clone(),
            end.road_point.clone(),
            &SpeedProfile::pedestrian(),
        )
        .expect("walks are only made between places the walking search connected");
        path.distance_m += self.metres_to_road + end.metres_to_road;
        path.geometry.insert(0, self.coord);
        path.geometry.push(end.coord);
        path.geometry.dedup();
        path
    }
}

pub(crate) fn station_walk_without_pathways_s(from: Coord, to: Coord) -> u32 {
    let straight_line_s = walking_s(from.distance_to(to)).round() as u32;
    SHORTEST_STATION_WALK_S.max(straight_line_s)
}

#[derive(Clone, Copy)]
pub(crate) struct StopWalk {
    pub stop: u32,
    pub walk_s: u32,
    pub door: u32,
}

#[derive(Clone, Copy)]
pub(crate) struct Change {
    pub to: u32,
    pub walk_s: u32,
    pub ready_after_s: u32,
    pub way: ChangeWay,
}

#[derive(Clone, Copy)]
pub(crate) enum ChangeWay {
    InsideTheStation,
    AlongTheStreet { from_door: u32, to_door: u32 },
}

pub(crate) struct Changes {
    first_change: Vec<usize>,
    changes: Vec<Change>,
}

impl Changes {
    fn new(changes_from_stops: Vec<Vec<Change>>) -> Self {
        let mut first_change = vec![0];
        let mut changes = Vec::new();
        for from_stop in changes_from_stops {
            changes.extend(from_stop);
            first_change.push(changes.len());
        }
        Self {
            first_change,
            changes,
        }
    }

    pub fn leaving(&self, stop: usize) -> &[Change] {
        &self.changes[self.first_change[stop]..self.first_change[stop + 1]]
    }

    pub fn mirrored(&self) -> Self {
        let stop_count = self.first_change.len() - 1;
        let mut changes_to_stops = vec![Vec::new(); stop_count];
        for (to, stop) in (0..).zip(0..stop_count) {
            for change in self.leaving(stop) {
                changes_to_stops[change.to as usize].push(Change { to, ..*change });
            }
        }
        Self::new(changes_to_stops)
    }
}

struct Door {
    place: Place,
    stops: Vec<StopBehindDoor>,
}

pub(crate) struct StopWalks {
    pub changes: Changes,
    doors: Vec<Door>,
    targets: TravelTimeTargets,
}

impl StopWalks {
    pub fn build(timetable: &mut Timetable, graph: &Graph) -> Result<Self, FeedError> {
        let doors_at_stops = (0..)
            .zip(&timetable.stops)
            .filter(|(_, stop)| stop.street_access != StreetAccess::ThroughEntrances)
            .map(|(stop_index, stop)| Entrance {
                coord: stop.coord,
                stops: vec![StopBehindDoor {
                    stop: stop_index,
                    from_street_s: 0,
                    to_street_s: 0,
                }],
            });
        let entrances = std::mem::take(&mut timetable.entrances);
        let doors: Vec<Door> = doors_at_stops
            .chain(entrances)
            .filter_map(|entrance| {
                Some(Door {
                    place: Place::snap(graph, "stop", entrance.coord).ok()?,
                    stops: entrance.stops,
                })
            })
            .collect();

        let mut has_door = vec![false; timetable.stops.len()];
        for behind in doors.iter().flat_map(|door| &door.stops) {
            has_door[behind.stop as usize] = true;
        }
        for (stop, has_door) in timetable.stops.iter().zip(has_door) {
            if !has_door {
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

        let road_points = doors
            .iter()
            .map(|door| door.place.road_point.clone())
            .collect();
        let mut walks = Self {
            targets: TravelTimeTargets::new(graph, road_points, &SpeedProfile::pedestrian()),
            doors,
            changes: Changes::new(Vec::new()),
        };
        walks.changes = Changes::new(walks.changes_from_every_stop(timetable, graph));
        Ok(walks)
    }

    fn changes_from_every_stop(&self, timetable: &Timetable, graph: &Graph) -> Vec<Vec<Change>> {
        let mut stops_in_station: HashMap<u32, Vec<u32>> = HashMap::new();
        for (stop_index, stop) in (0..).zip(&timetable.stops) {
            if let Some(station) = stop.station {
                stops_in_station
                    .entry(station)
                    .or_default()
                    .push(stop_index);
            }
        }
        let mut transfers_from: HashMap<u32, Vec<(u32, TransferRule)>> = HashMap::new();
        for transfer in &timetable.transfers {
            transfers_from
                .entry(transfer.from)
                .or_default()
                .push((transfer.to, transfer.rule));
        }
        let mut station_walks_from: HashMap<u32, Vec<&StationWalk>> = HashMap::new();
        for walk in &timetable.station_walks {
            station_walks_from.entry(walk.from).or_default().push(walk);
        }
        let mut doors_of_stop: Vec<Vec<(u32, u32)>> = vec![Vec::new(); timetable.stops.len()];
        for (door_index, door) in (0..).zip(&self.doors) {
            for behind in &door.stops {
                doors_of_stop[behind.stop as usize].push((door_index, behind.to_street_s));
            }
        }
        let street_walks = on_all_cores(self.doors.len(), |door| {
            self.doors_within(graph, &self.doors[door].place, LONGEST_CHANGE_WALK_S)
        });

        let changes_from = |stop_index: usize| {
            let mut changes: BTreeMap<u32, Change> = BTreeMap::new();
            let change = |to: u32, walk_s: u32, way: ChangeWay| Change {
                to,
                walk_s,
                ready_after_s: walk_s + CHANGE_S,
                way,
            };
            for &(from_door, to_street_s) in &doors_of_stop[stop_index] {
                for &(to_door, street_s) in &street_walks[from_door as usize] {
                    for behind in &self.doors[to_door as usize].stops {
                        let walk_s = to_street_s + street_s + behind.from_street_s;
                        if walk_s <= LONGEST_CHANGE_WALK_S {
                            let way = ChangeWay::AlongTheStreet { from_door, to_door };
                            keep_shorter(&mut changes, change(behind.stop, walk_s, way));
                        }
                    }
                }
            }

            let stop = &timetable.stops[stop_index];
            let from = stop_index as u32;
            let station_walks = station_walks_from.get(&from).into_iter().flatten();
            let has_pathway_to: HashSet<u32> = station_walks.clone().map(|walk| walk.to).collect();
            for &sibling in stop
                .station
                .and_then(|station| stops_in_station.get(&station))
                .into_iter()
                .flatten()
            {
                let other = &timetable.stops[sibling as usize];
                let is_reached_by_street = matches!(
                    (stop.street_access, other.street_access),
                    (StreetAccess::AtTheStop, StreetAccess::ThroughEntrances)
                        | (StreetAccess::ThroughEntrances, StreetAccess::AtTheStop)
                );
                if !is_reached_by_street && !has_pathway_to.contains(&sibling) {
                    let walk_s = station_walk_without_pathways_s(stop.coord, other.coord);
                    let inside = change(sibling, walk_s, ChangeWay::InsideTheStation);
                    changes.insert(sibling, inside);
                }
            }
            for walk in station_walks {
                let inside = change(walk.to, walk.walk_s, ChangeWay::InsideTheStation);
                keep_shorter(&mut changes, inside);
            }
            changes.insert(from, change(from, 0, ChangeWay::InsideTheStation));

            for &(to, rule) in transfers_from.get(&from).into_iter().flatten() {
                let Some(change) = changes.get_mut(&to) else {
                    continue;
                };
                change.ready_after_s = match rule {
                    TransferRule::VehicleWaits => change.walk_s,
                    TransferRule::MinimumTime(seconds) => seconds.max(change.walk_s + CHANGE_S),
                    TransferRule::NotPossible => {
                        changes.remove(&to);
                        continue;
                    }
                };
            }
            changes.into_values().collect()
        };
        on_all_cores(timetable.stops.len(), changes_from)
    }

    fn doors_within(&self, graph: &Graph, start: &Place, limit_s: u32) -> Vec<(u32, u32)> {
        let start_s = start.seconds_to_road();
        self.targets
            .seconds_within(graph, &start.road_point, f64::from(limit_s) - start_s)
            .into_iter()
            .map(|(door, road_s)| {
                let door_s = self.doors[door].place.seconds_to_road();
                (door as u32, (start_s + road_s + door_s).round() as u32)
            })
            .filter(|&(_, walk_s)| walk_s <= limit_s)
            .collect()
    }

    pub fn walks_to_stops(&self, graph: &Graph, start: &Place, limit_s: u32) -> Vec<StopWalk> {
        self.shortest_stop_walks(graph, start, limit_s, |behind| behind.from_street_s)
    }

    pub fn walks_from_stops(&self, graph: &Graph, end: &Place, limit_s: u32) -> Vec<StopWalk> {
        self.shortest_stop_walks(graph, end, limit_s, |behind| behind.to_street_s)
    }

    fn shortest_stop_walks(
        &self,
        graph: &Graph,
        place: &Place,
        limit_s: u32,
        station_s: impl Fn(&StopBehindDoor) -> u32,
    ) -> Vec<StopWalk> {
        let mut walks: BTreeMap<u32, StopWalk> = BTreeMap::new();
        for (door, street_s) in self.doors_within(graph, place, limit_s) {
            for behind in &self.doors[door as usize].stops {
                let walk = StopWalk {
                    stop: behind.stop,
                    walk_s: street_s + station_s(behind),
                    door,
                };
                let is_shorter = walks
                    .get(&walk.stop)
                    .is_none_or(|other| walk.walk_s < other.walk_s);
                if walk.walk_s <= limit_s && is_shorter {
                    walks.insert(walk.stop, walk);
                }
            }
        }
        walks.into_values().collect()
    }

    pub fn walk_starts_at_doors(
        &self,
        seconds_left_at_stop: &HashMap<u32, u32>,
    ) -> impl Iterator<Item = TimedStart> {
        self.doors.iter().filter_map(|door| {
            let seconds_left = door
                .stops
                .iter()
                .filter_map(|behind| {
                    let left_s = *seconds_left_at_stop.get(&behind.stop)?;
                    left_s.checked_sub(behind.to_street_s)
                })
                .max()?;
            Some(door.place.walk_start(f64::from(seconds_left)))
        })
    }

    pub fn door(&self, door: u32) -> &Place {
        &self.doors[door as usize].place
    }
}

fn keep_shorter(changes: &mut BTreeMap<u32, Change>, change: Change) {
    let is_shorter = changes
        .get(&change.to)
        .is_none_or(|other| change.walk_s < other.walk_s);
    if is_shorter {
        changes.insert(change.to, change);
    }
}

fn on_all_cores<Found: Send>(count: usize, find: impl Fn(usize) -> Found + Sync) -> Vec<Found> {
    let core_count = std::thread::available_parallelism().map_or(1, NonZeroUsize::get);
    let mut found: Vec<(usize, Found)> = Vec::with_capacity(count);
    std::thread::scope(|scope| {
        let workers: Vec<_> = (0..core_count)
            .map(|worker| {
                let find = &find;
                scope.spawn(move || {
                    (worker..count)
                        .step_by(core_count)
                        .map(|index| (index, find(index)))
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        for worker in workers {
            found.extend(worker.join().expect("the walking search does not panic"));
        }
    });
    found.sort_by_key(|&(index, _)| index);
    found.into_iter().map(|(_, found)| found).collect()
}

pub(crate) fn direct_walk_s(
    graph: &Graph,
    start: &Place,
    end: &Place,
    limit_s: u32,
) -> Option<u32> {
    let target = TravelTimeTargets::new(
        graph,
        vec![end.road_point.clone()],
        &SpeedProfile::pedestrian(),
    );
    let off_road_s = start.seconds_to_road() + end.seconds_to_road();
    target
        .seconds_within(graph, &start.road_point, f64::from(limit_s) - off_road_s)
        .get(&0)
        .map(|road_s| (off_road_s + road_s).round() as u32)
}
