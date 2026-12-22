use std::collections::{BTreeMap, HashMap};
use std::num::NonZeroUsize;

use itinera_core::{Route, TravelTimeTargets, astar};
use itinera_graph::{Coord, Graph, RoadPoint, SpeedProfile};

use crate::error::FeedError;
use crate::timetable::{Stop, Timetable, TransferRule};

const LONGEST_CHANGE_WALK_S: u32 = 600;
const CHANGE_S: u32 = 60;
// toronto's pathways.txt has a 90th percentile of 128 s between two platforms of one station
const SHORTEST_STATION_WALK_S: u32 = 120;

fn walking_s(metres: f64) -> f64 {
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

#[derive(Clone, Copy)]
pub(crate) struct StopWalk {
    pub stop: u32,
    pub walk_s: u32,
}

#[derive(Clone, Copy)]
pub(crate) struct Change {
    pub to: u32,
    pub walk_s: u32,
    pub ready_after_s: u32,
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

pub(crate) struct StopWalks {
    pub changes: Changes,
    places: Vec<Place>,
    stops: Vec<u32>,
    place_of_stop: Vec<Option<usize>>,
    targets: TravelTimeTargets,
}

impl StopWalks {
    pub fn build(timetable: &mut Timetable, graph: &Graph) -> Result<Self, FeedError> {
        let mut places = Vec::new();
        let mut stops = Vec::new();
        let mut place_of_stop = Vec::with_capacity(timetable.stops.len());
        for (stop_index, stop) in (0..).zip(&timetable.stops) {
            let Ok(place) = Place::snap(graph, "stop", stop.coord) else {
                timetable.feeds[stop.feed].stops_outside_road_network += 1;
                place_of_stop.push(None);
                continue;
            };
            place_of_stop.push(Some(places.len()));
            places.push(place);
            stops.push(stop_index);
        }
        for feed in &timetable.feeds {
            if feed.stops_outside_road_network == feed.stops {
                return Err(FeedError::OutsideRoadNetwork {
                    feed: feed.file.clone(),
                });
            }
        }

        let road_points = places
            .iter()
            .map(|place| place.road_point.clone())
            .collect();
        let mut walks = Self {
            targets: TravelTimeTargets::new(graph, road_points, &SpeedProfile::pedestrian()),
            places,
            stops,
            place_of_stop,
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

        let changes_from = |stop: usize| {
            let mut changes: BTreeMap<u32, Change> = BTreeMap::new();
            let mut add = |to: u32, walk_s: u32| {
                let change = Change {
                    to,
                    walk_s,
                    ready_after_s: walk_s + CHANGE_S,
                };
                changes.insert(to, change);
            };
            if let Some(place) = self.place_of_stop[stop] {
                let limit_s = LONGEST_CHANGE_WALK_S;
                for walk in self.stops_within(graph, &self.places[place], limit_s) {
                    add(walk.stop, walk.walk_s);
                }
            }
            let Stop { station, coord, .. } = &timetable.stops[stop];
            for &sibling in station
                .and_then(|station| stops_in_station.get(&station))
                .into_iter()
                .flatten()
            {
                let straight_line_m = coord.distance_to(timetable.stops[sibling as usize].coord);
                let straight_line_s = walking_s(straight_line_m).round() as u32;
                add(sibling, SHORTEST_STATION_WALK_S.max(straight_line_s));
            }
            let stop = stop as u32;
            add(stop, 0);
            for &(to, rule) in transfers_from.get(&stop).into_iter().flatten() {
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
            changes.into_values().collect::<Vec<_>>()
        };

        let core_count = std::thread::available_parallelism().map_or(1, NonZeroUsize::get);
        let mut changes = vec![Vec::new(); timetable.stops.len()];
        std::thread::scope(|scope| {
            let workers: Vec<_> = (0..core_count)
                .map(|worker| {
                    let changes_from = &changes_from;
                    scope.spawn(move || {
                        (worker..timetable.stops.len())
                            .step_by(core_count)
                            .map(|stop| (stop, changes_from(stop)))
                            .collect::<Vec<_>>()
                    })
                })
                .collect();
            for worker in workers {
                for (stop, found) in worker.join().expect("the walking search does not panic") {
                    changes[stop] = found;
                }
            }
        });
        changes
    }

    pub fn stops_within(&self, graph: &Graph, start: &Place, limit_s: u32) -> Vec<StopWalk> {
        let start_s = start.seconds_to_road();
        self.targets
            .seconds_within(graph, &start.road_point, f64::from(limit_s) - start_s)
            .into_iter()
            .map(|(place, road_s)| StopWalk {
                stop: self.stops[place],
                walk_s: (start_s + road_s + self.places[place].seconds_to_road()).round() as u32,
            })
            .filter(|walk| walk.walk_s <= limit_s)
            .collect()
    }

    pub fn place(&self, stop: usize) -> &Place {
        let place = self.place_of_stop[stop].expect("walks only reach stops on the road network");
        &self.places[place]
    }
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
