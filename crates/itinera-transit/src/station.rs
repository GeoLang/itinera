use std::cmp::Reverse;
use std::collections::{BTreeMap, BinaryHeap, HashMap, HashSet};

use itinera_graph::Coord;

use crate::error::FeedError;
use crate::feed::{Places, StationPoint, StopAccess};
use crate::feed_table::FeedArchive;
use crate::stop_walks::{station_walk_without_pathways_s, walking_s};
use crate::timetable::{Entrance, StationWalk, StopBehindDoor, StreetAccess, Timetable};

type SecondsBetween = BTreeMap<(usize, usize), u32>;

pub(crate) fn read_station_walks(
    archive: &mut FeedArchive,
    places: &Places,
    timetable: &mut Timetable,
) -> Result<(), FeedError> {
    let pathways = read_pathways(archive, places)?;
    let walks = walks_between(&pathways, |point| match places.station_points[point] {
        StationPoint::Platform(platform) => {
            let platform = &places.platforms[platform];
            platform.stop.map(|_| platform.coord)
        }
        StationPoint::Entrance(entrance) => Some(places.entrances[entrance].coord),
        StationPoint::Node => None,
    });

    let mut behind_entrance: Vec<Vec<StopBehindDoor>> = vec![Vec::new(); places.entrances.len()];
    for (&(from, to), &walk_s) in &walks {
        let StationPoint::Platform(platform) = places.station_points[to] else {
            continue;
        };
        let platform = &places.platforms[platform];
        let stop = platform
            .stop
            .expect("walks only end at platforms with service");
        match places.station_points[from] {
            StationPoint::Platform(from) => timetable.station_walks.push(StationWalk {
                from: places.platforms[from]
                    .stop
                    .expect("walks only start at platforms with service"),
                to: stop,
                walk_s,
            }),
            StationPoint::Entrance(entrance)
                if platform.stop_access != Some(StopAccess::FromTheStreet) =>
            {
                behind_entrance[entrance].push(StopBehindDoor {
                    stop,
                    from_street_s: walk_s,
                    to_street_s: walks[&(to, from)],
                });
                timetable.stops[stop as usize].street_access = StreetAccess::ThroughEntrances;
            }
            StationPoint::Entrance(_) | StationPoint::Node => {}
        }
    }

    let mut entrances_of_station: HashMap<u32, Vec<usize>> = HashMap::new();
    for (index, entrance) in places.entrances.iter().enumerate() {
        entrances_of_station
            .entry(entrance.station)
            .or_default()
            .push(index);
    }
    let subway_stops: HashSet<u32> = timetable
        .patterns
        .iter()
        .filter(|pattern| timetable.routes[pattern.route as usize].is_subway())
        .flat_map(|pattern| &pattern.stops)
        .map(|pattern_stop| pattern_stop.stop)
        .collect();
    for platform in &places.platforms {
        let Some(stop) = platform.stop else {
            continue;
        };
        let is_subway = subway_stops.contains(&stop);
        let street_access = &mut timetable.stops[stop as usize].street_access;
        match platform.stop_access {
            Some(StopAccess::FromTheStreet) => *street_access = StreetAccess::AtTheStop,
            Some(StopAccess::ThroughEntrances) | None
                if *street_access == StreetAccess::NotInTheFeed
                    && (is_subway || platform.stop_access.is_some()) =>
            {
                let station = platform.station;
                let entrances = station.and_then(|station| entrances_of_station.get(&station));
                let behind_door_at = |door: Coord| {
                    let walk_s = station_walk_without_pathways_s(door, platform.coord);
                    StopBehindDoor {
                        stop,
                        from_street_s: walk_s,
                        to_street_s: walk_s,
                    }
                };
                for &index in entrances.into_iter().flatten() {
                    behind_entrance[index].push(behind_door_at(places.entrances[index].coord));
                    *street_access = StreetAccess::ThroughEntrances;
                }
                if entrances.is_none() && is_subway {
                    timetable.entrances.push(Entrance {
                        coord: platform.coord,
                        stops: vec![behind_door_at(platform.coord)],
                    });
                    *street_access = StreetAccess::ThroughEntrances;
                }
            }
            Some(StopAccess::ThroughEntrances) | None => {}
        }
    }
    let entrances = places.entrances.iter().zip(behind_entrance);
    timetable
        .entrances
        .extend(
            entrances
                .filter(|(_, stops)| !stops.is_empty())
                .map(|(entrance, stops)| Entrance {
                    coord: entrance.coord,
                    stops,
                }),
        );
    Ok(())
}

struct Pathway {
    to: usize,
    walk_s: u32,
    is_untimed: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct PathwayTime {
    walk_s: u32,
    has_untimed_part: bool,
}

fn read_pathways(
    archive: &mut FeedArchive,
    places: &Places,
) -> Result<HashMap<usize, Vec<Pathway>>, FeedError> {
    const LAST_PATHWAY_MODE: u8 = 7;
    let mut pathways: HashMap<usize, Vec<Pathway>> = HashMap::new();
    let Some(table) = archive.optional_table("pathways.txt")? else {
        return Ok(pathways);
    };
    let from_stop_id = table.column("from_stop_id")?;
    let to_stop_id = table.column("to_stop_id")?;
    let pathway_mode = table.column("pathway_mode")?;
    let is_bidirectional = table.column("is_bidirectional")?;
    let traversal_time = table.optional_column("traversal_time");
    let length = table.optional_column("length");
    table.for_each_row(|row| {
        let from = places.station_point_ids.find(row, from_stop_id)? as usize;
        let to = places.station_point_ids.find(row, to_stop_id)? as usize;
        if !(1..=LAST_PATHWAY_MODE).contains(&row.number(pathway_mode)?) {
            return Err(row.invalid(pathway_mode));
        }
        let length_m = row.optional_distance(length)?;
        let known_s = row
            .optional_number(traversal_time)?
            .or_else(|| length_m.map(|metres| walking_s(f64::from(metres)).round() as u32));
        let pathway_to = |to: usize| Pathway {
            to,
            walk_s: known_s.unwrap_or(0),
            is_untimed: known_s.is_none(),
        };
        pathways.entry(from).or_default().push(pathway_to(to));
        match row.text(is_bidirectional)? {
            "0" => {}
            "1" => pathways.entry(to).or_default().push(pathway_to(from)),
            _ => return Err(row.invalid(is_bidirectional)),
        }
        Ok(())
    })?;
    Ok(pathways)
}

fn walks_between(
    pathways: &HashMap<usize, Vec<Pathway>>,
    coord_of_end: impl Fn(usize) -> Option<Coord>,
) -> SecondsBetween {
    let mut walks = SecondsBetween::new();
    for &start in pathways.keys() {
        let Some(start_coord) = coord_of_end(start) else {
            continue;
        };
        for (end, time) in times_from(pathways, start) {
            let Some(end_coord) = coord_of_end(end).filter(|_| end != start) else {
                continue;
            };
            let straight_line_s = walking_s(start_coord.distance_to(end_coord)).round() as u32;
            let walk_s = if time.has_untimed_part {
                time.walk_s.max(straight_line_s)
            } else {
                time.walk_s
            };
            walks.insert((start, end), walk_s);
        }
    }
    // toronto's dundas west station has pathways out of its subway platforms and none into them
    for ((from, to), walk_s) in walks.clone() {
        walks.entry((to, from)).or_insert(walk_s);
    }
    walks
}

fn times_from(
    pathways: &HashMap<usize, Vec<Pathway>>,
    start: usize,
) -> HashMap<usize, PathwayTime> {
    let at_the_start = PathwayTime {
        walk_s: 0,
        has_untimed_part: false,
    };
    let mut time_to = HashMap::from([(start, at_the_start)]);
    let mut queue = BinaryHeap::from([Reverse((at_the_start, start))]);
    while let Some(Reverse((time, point))) = queue.pop() {
        if time > time_to[&point] {
            continue;
        }
        for pathway in pathways.get(&point).into_iter().flatten() {
            let arrival = PathwayTime {
                walk_s: time.walk_s + pathway.walk_s,
                has_untimed_part: time.has_untimed_part || pathway.is_untimed,
            };
            if time_to
                .get(&pathway.to)
                .is_none_or(|earliest| arrival < *earliest)
            {
                time_to.insert(pathway.to, arrival);
                queue.push(Reverse((arrival, pathway.to)));
            }
        }
    }
    time_to
}
