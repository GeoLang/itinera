use std::cmp::Reverse;
use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::path::PathBuf;
use std::sync::Arc;

use itinera_graph::Coord;
use jiff::civil::Date;
use jiff::tz::TimeZone;

use crate::error::FeedError;
use crate::feed_table::{Column, FeedArchive, Row};
use crate::station::read_station_walks;
use crate::timetable::{
    Calendar, Feed, FeedIds, LeftOutForWheelchair, PatternStop, Route, Service, Shape, Stop,
    StopPattern, StopTime, StreetAccess, Timetable, Transfer, TransferRule, Trip, WheelchairAccess,
};

struct Agency {
    id: Option<String>,
    name: String,
}

struct FeedAgencies {
    agencies: Vec<Agency>,
    time_zone_name: String,
    time_zone: TimeZone,
}

pub(crate) fn read_feeds(paths: &[PathBuf]) -> Result<Timetable, FeedError> {
    let mut opened = Vec::with_capacity(paths.len());
    for path in paths {
        let mut archive = FeedArchive::open(path)?;
        let agencies = read_agencies(&mut archive)?;
        opened.push((archive, agencies));
    }
    let (first_archive, first_agencies) = opened.first().expect("callers pass at least one feed");
    let mut timetable = Timetable {
        feeds: Vec::new(),
        ids: Vec::new(),
        time_zone: first_agencies.time_zone.clone(),
        stops: Vec::new(),
        routes: Vec::new(),
        patterns: Vec::new(),
        stop_sequences: Vec::new(),
        trips: Vec::new(),
        stop_times: Vec::new(),
        shapes: Vec::new(),
        services: Vec::new(),
        transfers: Vec::new(),
        station_walks: Vec::new(),
        entrances: Vec::new(),
        station_count: 0,
        latest_time_s: 0,
    };
    for (archive, agencies) in &opened {
        if agencies.time_zone_name != first_agencies.time_zone_name {
            return Err(FeedError::SecondTimeZone {
                feed: archive.feed.clone(),
                time_zone: agencies.time_zone_name.clone(),
                first_feed: first_archive.feed.clone(),
                first_time_zone: first_agencies.time_zone_name.clone(),
            });
        }
    }
    for (mut archive, agencies) in opened {
        read_feed(&mut archive, agencies.agencies, &mut timetable)?;
    }
    Ok(timetable)
}

fn read_agencies(archive: &mut FeedArchive) -> Result<FeedAgencies, FeedError> {
    let feed = archive.feed.clone();
    let table = archive.table("agency.txt")?;
    let agency_id = table.optional_column("agency_id");
    let agency_name = table.column("agency_name")?;
    let agency_timezone = table.column("agency_timezone")?;

    let mut agencies = Vec::new();
    let mut zone: Option<(String, TimeZone)> = None;
    table.for_each_row(|row| {
        agencies.push(Agency {
            id: row.optional_text(agency_id).map(str::to_string),
            name: row.text(agency_name)?.to_string(),
        });
        let name = row.text(agency_timezone)?;
        match &zone {
            Some((first_name, _)) if first_name != name => Err(row.error(format!(
                "agency_timezone '{name}' differs from '{first_name}'"
            ))),
            Some(_) => Ok(()),
            None => {
                let time_zone = TimeZone::get(name).map_err(|_| row.unknown(agency_timezone))?;
                zone = Some((name.to_string(), time_zone));
                Ok(())
            }
        }
    })?;
    let (time_zone_name, time_zone) = zone.ok_or_else(|| FeedError::MissingFile {
        feed,
        file: "a row in agency.txt".to_string(),
    })?;
    Ok(FeedAgencies {
        agencies,
        time_zone_name,
        time_zone,
    })
}

pub(crate) struct Ids {
    column: Column,
    index_of: HashMap<String, u32>,
}

impl Ids {
    fn new(column: Column) -> Self {
        Self {
            column,
            index_of: HashMap::new(),
        }
    }

    fn insert(&mut self, row: &Row, index: usize) -> Result<(), FeedError> {
        let id = row.text(self.column)?;
        match self.index_of.entry(id.to_string()) {
            Entry::Occupied(_) => Err(row.error(format!("second row with the id '{id}'"))),
            Entry::Vacant(entry) => {
                entry.insert(index_u32(index));
                Ok(())
            }
        }
    }

    pub fn find(&self, row: &Row, reference: Column) -> Result<u32, FeedError> {
        self.index_of
            .get(row.text(reference)?)
            .copied()
            .ok_or_else(|| row.unknown(reference))
    }

    fn id_of(&self, index: u32) -> String {
        self.index_of
            .iter()
            .find(|&(_, &other)| other == index)
            .map(|(id, _)| id.clone())
            .expect("callers pass an index from this map")
    }

    fn find_optional(&self, row: &Row, reference: Column) -> Result<Option<u32>, FeedError> {
        row.optional_text(reference)
            .map(|_| self.find(row, reference))
            .transpose()
    }
}

fn index_u32(index: usize) -> u32 {
    u32::try_from(index).expect("a feed has fewer than 2^32 rows")
}

fn count_unknown(values: impl Iterator<Item = WheelchairAccess>) -> usize {
    values
        .filter(|&access| access == WheelchairAccess::Unknown)
        .count()
}

fn read_feed(
    archive: &mut FeedArchive,
    agencies: Vec<Agency>,
    timetable: &mut Timetable,
) -> Result<(), FeedError> {
    let mut places = read_places(archive, timetable)?;
    let routes = read_routes(archive, &agencies, timetable)?;
    let services = read_services(archive, timetable)?;
    let shapes = read_shapes(archive, timetable)?;
    let trips = read_trips(archive, &routes, &services.ids, &shapes)?;
    let frequencies = read_frequencies(archive, &trips.ids)?;
    let first_stop = timetable.stops.len();
    let read = read_stop_times(archive, &trips, &frequencies, &mut places, timetable)?;
    let skipped_route_or_trip_transfers = read_transfers(archive, &places, timetable)?;
    let accessible_stops_without_step_free_way = read_station_walks(archive, &places, timetable)?;
    let info = read_feed_info(archive)?;
    let trips_access = trips.rows.iter().map(|trip| trip.wheelchair_access);
    let stops_access = timetable.stops[first_stop..]
        .iter()
        .map(|stop| stop.wheelchair_access);
    let entrances_access = places
        .entrances
        .iter()
        .map(|entrance| entrance.wheelchair_access);
    let left_out_for_wheelchair = LeftOutForWheelchair {
        trips_without_information: count_unknown(trips_access),
        stops_without_information: count_unknown(stops_access),
        entrances_without_information: count_unknown(entrances_access),
        accessible_stops_without_step_free_way,
    };

    timetable.feeds.push(Feed {
        file: archive.feed.clone(),
        publisher: info.publisher,
        version: info.version,
        agencies: agencies.into_iter().map(|agency| agency.name).collect(),
        service_start: services.start,
        service_end: services.end,
        stops: timetable.stops.len() - first_stop,
        routes: routes.index_of.len(),
        trips: trips.rows.len(),
        skipped_trips_under_two_stops: read.trips_under_two_stops,
        skipped_pickup_window_rows: read.pickup_window_rows,
        skipped_route_or_trip_transfers,
        stops_outside_road_network: 0,
        left_out_for_wheelchair,
    });
    timetable.ids.push(FeedIds {
        stops: stops_by_id(&places),
        routes: routes.index_of,
        trips: trips
            .ids
            .index_of
            .into_iter()
            .map(|(id, row)| (id, read.trips_of_row[row as usize].clone()))
            .collect(),
    });
    Ok(())
}

fn stops_by_id(places: &Places) -> HashMap<String, Vec<u32>> {
    let mut platforms_of_station: HashMap<u32, Vec<u32>> = HashMap::new();
    for platform in &places.platforms {
        if let (Some(station), Some(stop)) = (platform.station, platform.stop) {
            platforms_of_station.entry(station).or_default().push(stop);
        }
    }
    let platforms = places.platform_ids.index_of.iter().map(|(id, &platform)| {
        let stop = places.platforms[platform as usize].stop;
        (id.clone(), stop.into_iter().collect())
    });
    let stations = places.station_ids.index_of.iter().map(|(id, station)| {
        let stops = platforms_of_station.remove(station);
        (id.clone(), stops.unwrap_or_default())
    });
    platforms.chain(stations).collect()
}

pub(crate) struct Platform {
    name: Option<String>,
    pub coord: Coord,
    pub station: Option<u32>,
    pub stop_access: Option<StopAccess>,
    pub wheelchair_access: WheelchairAccess,
    pub stop: Option<u32>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum StopAccess {
    ThroughEntrances,
    FromTheStreet,
}

pub(crate) struct StationEntrance {
    pub coord: Coord,
    pub station: u32,
    pub wheelchair_access: WheelchairAccess,
}

#[derive(Clone, Copy)]
pub(crate) enum StationPoint {
    Platform(usize),
    Entrance(usize),
    Node,
}

pub(crate) struct Places {
    pub platforms: Vec<Platform>,
    pub entrances: Vec<StationEntrance>,
    pub station_points: Vec<StationPoint>,
    pub station_point_ids: Ids,
    platform_ids: Ids,
    station_ids: Ids,
}

// gtfs location_type values
const PLATFORM: u8 = 0;
const STATION: u8 = 1;
const ENTRANCE: u8 = 2;
const BOARDING_AREA: u8 = 4;

fn wheelchair_access(row: &Row, column: Column) -> Result<WheelchairAccess, FeedError> {
    match row.optional_text(column) {
        None | Some("0") => Ok(WheelchairAccess::Unknown),
        Some("1") => Ok(WheelchairAccess::Possible),
        Some("2") => Ok(WheelchairAccess::NotPossible),
        Some(_) => Err(row.invalid(column)),
    }
}

fn read_places(archive: &mut FeedArchive, timetable: &mut Timetable) -> Result<Places, FeedError> {
    let table = archive.table("stops.txt")?;
    let stop_id = table.column("stop_id")?;
    let stop_name = table.optional_column("stop_name");
    let stop_lat = table.column("stop_lat")?;
    let stop_lon = table.column("stop_lon")?;
    let location_type = table.optional_column("location_type");
    let wheelchair_boarding = table.optional_column("wheelchair_boarding");
    let mut station_ids = Ids::new(stop_id);
    let mut access_of_station: HashMap<u32, WheelchairAccess> = HashMap::new();
    let kind_of = |row: &Row| -> Result<u8, FeedError> {
        match row.optional_number(location_type)? {
            Some(kind) if kind > BOARDING_AREA => Err(row.invalid(location_type)),
            kind => Ok(kind.unwrap_or(PLATFORM)),
        }
    };
    let coord_of = |row: &Row| -> Result<Coord, FeedError> {
        Ok(Coord::new(
            row.degrees(stop_lat, 90.0)?,
            row.degrees(stop_lon, 180.0)?,
        ))
    };
    table.for_each_row(|row| {
        if kind_of(row)? == STATION {
            station_ids.insert(row, timetable.station_count)?;
            access_of_station.insert(
                index_u32(timetable.station_count),
                wheelchair_access(row, wheelchair_boarding)?,
            );
            timetable.station_count += 1;
        }
        Ok(())
    })?;

    let access_of = |row: &Row, station: Option<u32>| -> Result<WheelchairAccess, FeedError> {
        let access = wheelchair_access(row, wheelchair_boarding)?;
        Ok(match (access, station) {
            (WheelchairAccess::Unknown, Some(station)) => access_of_station[&station],
            _ => access,
        })
    };

    let table = archive.table("stops.txt")?;
    let parent_station = table.optional_column("parent_station");
    let stop_access = table.optional_column("stop_access");
    let mut platforms = Vec::new();
    let mut platform_ids = Ids::new(stop_id);
    table.for_each_row(|row| {
        if kind_of(row)? != PLATFORM {
            return Ok(());
        }
        platform_ids.insert(row, platforms.len())?;
        let station = station_ids.find_optional(row, parent_station)?;
        platforms.push(Platform {
            name: row.optional_text(stop_name).map(str::to_string),
            coord: coord_of(row)?,
            station,
            stop_access: match row.optional_text(stop_access) {
                None => None,
                Some("0") => Some(StopAccess::ThroughEntrances),
                Some("1") => Some(StopAccess::FromTheStreet),
                Some(_) => return Err(row.invalid(stop_access)),
            },
            wheelchair_access: access_of(row, station)?,
            stop: None,
        });
        Ok(())
    })?;

    let mut station_points: Vec<StationPoint> =
        (0..platforms.len()).map(StationPoint::Platform).collect();
    let mut station_point_ids = Ids::new(stop_id);
    let mut entrances = Vec::new();
    let table = archive.table("stops.txt")?;
    table.for_each_row(|row| {
        match kind_of(row)? {
            STATION => {}
            PLATFORM => {
                let platform = platform_ids.find(row, stop_id)?;
                station_point_ids.insert(row, platform as usize)?;
            }
            BOARDING_AREA => {
                let platform = platform_ids.find(row, parent_station)?;
                station_point_ids.insert(row, platform as usize)?;
            }
            ENTRANCE => {
                station_point_ids.insert(row, station_points.len())?;
                station_points.push(StationPoint::Entrance(entrances.len()));
                let station = station_ids.find(row, parent_station)?;
                entrances.push(StationEntrance {
                    coord: coord_of(row)?,
                    station,
                    wheelchair_access: access_of(row, Some(station))?,
                });
            }
            _ => {
                station_point_ids.insert(row, station_points.len())?;
                station_points.push(StationPoint::Node);
            }
        }
        Ok(())
    })?;
    Ok(Places {
        platforms,
        entrances,
        station_points,
        station_point_ids,
        platform_ids,
        station_ids,
    })
}

fn read_routes(
    archive: &mut FeedArchive,
    agencies: &[Agency],
    timetable: &mut Timetable,
) -> Result<Ids, FeedError> {
    let table = archive.table("routes.txt")?;
    let mut ids = Ids::new(table.column("route_id")?);
    let agency_id = table.optional_column("agency_id");
    let short_name = table.optional_column("route_short_name");
    let long_name = table.optional_column("route_long_name");
    let route_type = table.column("route_type")?;
    let route_color = table.optional_column("route_color");
    table.for_each_row(|row| {
        let agency = match row.optional_text(agency_id) {
            Some(id) => agencies
                .iter()
                .find(|agency| agency.id.as_deref() == Some(id))
                .ok_or_else(|| row.unknown(agency_id))?,
            None if agencies.len() == 1 => &agencies[0],
            None => return Err(row.error("empty agency_id with several agencies".to_string())),
        };
        let color = row.optional_text(route_color);
        if color.is_some_and(|color| {
            color.len() != 6 || !color.bytes().all(|byte| byte.is_ascii_hexdigit())
        }) {
            return Err(row.invalid(route_color));
        }
        ids.insert(row, timetable.routes.len())?;
        timetable.routes.push(Arc::new(Route {
            short_name: row.optional_text(short_name).map(str::to_string),
            long_name: row.optional_text(long_name).map(str::to_string),
            route_type: row.number(route_type)?,
            color: color.map(str::to_string),
            agency: agency.name.clone(),
            agency_id: agency.id.clone(),
        }));
        Ok(())
    })?;
    Ok(ids)
}

struct FeedServices {
    ids: Ids,
    start: Date,
    end: Date,
}

fn read_services(
    archive: &mut FeedArchive,
    timetable: &mut Timetable,
) -> Result<FeedServices, FeedError> {
    let feed = archive.feed.clone();
    let date = |row: &Row, column: Column| -> Result<Date, FeedError> {
        Date::strptime("%Y%m%d", row.text(column)?).map_err(|_| row.invalid(column))
    };
    let mut ids: Option<Ids> = None;
    let mut dates = Vec::new();

    if let Some(table) = archive.optional_table("calendar.txt")? {
        let ids = ids.insert(Ids::new(table.column("service_id")?));
        let weekdays = [
            table.column("monday")?,
            table.column("tuesday")?,
            table.column("wednesday")?,
            table.column("thursday")?,
            table.column("friday")?,
            table.column("saturday")?,
            table.column("sunday")?,
        ];
        let start_date = table.column("start_date")?;
        let end_date = table.column("end_date")?;
        table.for_each_row(|row| {
            let mut runs_from_monday = [false; 7];
            for (runs, column) in runs_from_monday.iter_mut().zip(weekdays) {
                *runs = match row.text(column)? {
                    "0" => false,
                    "1" => true,
                    _ => return Err(row.invalid(column)),
                };
            }
            let calendar = Calendar {
                runs_from_monday,
                start: date(row, start_date)?,
                end: date(row, end_date)?,
            };
            dates.extend([calendar.start, calendar.end]);
            ids.insert(row, timetable.services.len())?;
            timetable.services.push(Service {
                calendar: Some(calendar),
                ..Service::default()
            });
            Ok(())
        })?;
    }

    if let Some(table) = archive.optional_table("calendar_dates.txt")? {
        let service_id = table.column("service_id")?;
        let ids = ids.get_or_insert_with(|| Ids::new(service_id));
        let exception_date = table.column("date")?;
        let exception_type = table.column("exception_type")?;
        table.for_each_row(|row| {
            let service = match ids.index_of.get(row.text(service_id)?) {
                Some(&service) => service as usize,
                None => {
                    ids.insert(row, timetable.services.len())?;
                    timetable.services.push(Service::default());
                    timetable.services.len() - 1
                }
            };
            let service = &mut timetable.services[service];
            let date = date(row, exception_date)?;
            match row.text(exception_type)? {
                "1" => {
                    service.added.push(date);
                    dates.push(date);
                }
                "2" => service.removed.push(date),
                _ => return Err(row.invalid(exception_type)),
            }
            Ok(())
        })?;
    }

    let missing = |file: &str| FeedError::MissingFile {
        feed: feed.clone(),
        file: file.to_string(),
    };
    let ids = ids.ok_or_else(|| missing("calendar.txt or calendar_dates.txt"))?;
    let (Some(&start), Some(&end)) = (dates.iter().min(), dates.iter().max()) else {
        return Err(missing("a service date in calendar.txt"));
    };
    Ok(FeedServices { ids, start, end })
}

struct ShapeRow {
    shape: u32,
    sequence: u32,
    distance: Option<f32>,
    coord: Coord,
}

fn read_shapes(archive: &mut FeedArchive, timetable: &mut Timetable) -> Result<Ids, FeedError> {
    let feed = archive.feed.clone();
    let Some(table) = archive.optional_table("shapes.txt")? else {
        return Ok(Ids::new(Column::absent("shape_id")));
    };
    let shape_id = table.column("shape_id")?;
    let latitude = table.column("shape_pt_lat")?;
    let longitude = table.column("shape_pt_lon")?;
    let sequence = table.column("shape_pt_sequence")?;
    let shape_distance = table.optional_column("shape_dist_traveled");
    let mut ids = Ids::new(shape_id);
    let first_shape = timetable.shapes.len();
    let mut rows = Vec::new();
    table.for_each_row(|row| {
        let shape = match ids.index_of.get(row.text(shape_id)?) {
            Some(&shape) => shape,
            None => {
                let shape = first_shape + ids.index_of.len();
                ids.insert(row, shape)?;
                index_u32(shape)
            }
        };
        rows.push(ShapeRow {
            shape,
            sequence: row.number(sequence)?,
            distance: row.optional_distance(shape_distance)?,
            coord: Coord::new(row.degrees(latitude, 90.0)?, row.degrees(longitude, 180.0)?),
        });
        Ok(())
    })?;
    rows.sort_by_key(|row| (row.shape, row.sequence));

    for points in rows.chunk_by(|left, right| left.shape == right.shape) {
        let distances: Option<Vec<f32>> = points.iter().map(|point| point.distance).collect();
        if distances
            .as_ref()
            .is_some_and(|distances| !distances.is_sorted())
        {
            return Err(FeedError::Shape {
                feed,
                shape_id: ids.id_of(points[0].shape),
                problem: "shape_dist_traveled decreases along the shape".to_string(),
            });
        }
        timetable.shapes.push(Shape {
            points: points.iter().map(|point| point.coord).collect(),
            distances,
        });
    }
    Ok(ids)
}

struct TripRow {
    route: u32,
    service: u32,
    shape: Option<u32>,
    headsign: Option<Arc<str>>,
    wheelchair_access: WheelchairAccess,
}

struct FeedTrips {
    ids: Ids,
    rows: Vec<TripRow>,
}

fn read_trips(
    archive: &mut FeedArchive,
    routes: &Ids,
    services: &Ids,
    shapes: &Ids,
) -> Result<FeedTrips, FeedError> {
    let table = archive.table("trips.txt")?;
    let mut ids = Ids::new(table.column("trip_id")?);
    let route_id = table.column("route_id")?;
    let service_id = table.column("service_id")?;
    let shape_id = table.optional_column("shape_id");
    let trip_headsign = table.optional_column("trip_headsign");
    let wheelchair_accessible = table.optional_column("wheelchair_accessible");
    let mut rows = Vec::new();
    let mut headsigns: HashSet<Arc<str>> = HashSet::new();
    table.for_each_row(|row| {
        ids.insert(row, rows.len())?;
        let headsign = row.optional_text(trip_headsign).map(|text| {
            headsigns.get(text).cloned().unwrap_or_else(|| {
                let headsign: Arc<str> = text.into();
                headsigns.insert(headsign.clone());
                headsign
            })
        });
        rows.push(TripRow {
            route: routes.find(row, route_id)?,
            service: services.find(row, service_id)?,
            shape: shapes.find_optional(row, shape_id)?,
            headsign,
            wheelchair_access: wheelchair_access(row, wheelchair_accessible)?,
        });
        Ok(())
    })?;
    Ok(FeedTrips { ids, rows })
}

struct Frequency {
    start_s: u32,
    end_s: u32,
    headway_s: u32,
    is_approximate: bool,
}

fn read_frequencies(
    archive: &mut FeedArchive,
    trips: &Ids,
) -> Result<HashMap<u32, Vec<Frequency>>, FeedError> {
    let mut frequencies: HashMap<u32, Vec<Frequency>> = HashMap::new();
    let Some(table) = archive.optional_table("frequencies.txt")? else {
        return Ok(frequencies);
    };
    let trip_id = table.column("trip_id")?;
    let start_time = table.column("start_time")?;
    let end_time = table.column("end_time")?;
    let headway_secs = table.column("headway_secs")?;
    let exact_times = table.optional_column("exact_times");
    table.for_each_row(|row| {
        let frequency = Frequency {
            start_s: row.seconds(start_time)?,
            end_s: row.seconds(end_time)?,
            headway_s: row.number(headway_secs)?,
            is_approximate: match row.optional_text(exact_times) {
                None | Some("0") => true,
                Some("1") => false,
                Some(_) => return Err(row.invalid(exact_times)),
            },
        };
        if frequency.headway_s == 0 {
            return Err(row.invalid(headway_secs));
        }
        frequencies
            .entry(trips.find(row, trip_id)?)
            .or_default()
            .push(frequency);
        Ok(())
    })?;
    Ok(frequencies)
}

struct StopTimeRow {
    trip: u32,
    sequence: u32,
    stop: u32,
    // f32 and u32 sentinels keep a row at 28 bytes, toronto has 6.4 million rows
    arrival_s: u32,
    departure_s: u32,
    shape_distance: f32,
    pickup_type: u8,
    drop_off_type: u8,
}

const NO_TIME: u32 = u32::MAX;

struct ReadStopTimes {
    trips_of_row: Vec<Range<u32>>,
    trips_under_two_stops: usize,
    pickup_window_rows: usize,
}

fn read_stop_times(
    archive: &mut FeedArchive,
    trips: &FeedTrips,
    frequencies: &HashMap<u32, Vec<Frequency>>,
    places: &mut Places,
    timetable: &mut Timetable,
) -> Result<ReadStopTimes, FeedError> {
    let feed = archive.feed.clone();
    let feed_index = timetable.feeds.len();
    let table = archive.table("stop_times.txt")?;
    let trip_id = table.column("trip_id")?;
    let stop_id = table.column("stop_id")?;
    let stop_sequence = table.column("stop_sequence")?;
    let arrival_time = table.column("arrival_time")?;
    let departure_time = table.column("departure_time")?;
    let pickup_type = table.optional_column("pickup_type");
    let drop_off_type = table.optional_column("drop_off_type");
    let shape_distance = table.optional_column("shape_dist_traveled");
    let windows = [
        table.optional_column("start_pickup_drop_off_window"),
        table.optional_column("end_pickup_drop_off_window"),
    ];
    let boarding_rule = |row: &Row, column: Column| -> Result<u8, FeedError> {
        match row.optional_number(column)? {
            Some(rule) if rule > 3 => Err(row.invalid(column)),
            rule => Ok(rule.unwrap_or(0)),
        }
    };

    let mut rows = Vec::new();
    let mut pickup_window_rows = 0;
    table.for_each_row(|row| {
        if windows
            .iter()
            .any(|&window| row.optional_text(window).is_some())
        {
            pickup_window_rows += 1;
            return Ok(());
        }
        let platform = places.platform_ids.find(row, stop_id)? as usize;
        let platform = &mut places.platforms[platform];
        let stop = match platform.stop {
            Some(stop) => stop,
            None => {
                let stop = index_u32(timetable.stops.len());
                timetable.stops.push(Stop {
                    feed: feed_index,
                    name: platform.name.clone(),
                    coord: platform.coord,
                    station: platform.station,
                    street_access: StreetAccess::NotInTheFeed,
                    wheelchair_access: platform.wheelchair_access,
                });
                platform.stop = Some(stop);
                stop
            }
        };
        let arrival_s = row.optional_seconds(arrival_time)?;
        let departure_s = row.optional_seconds(departure_time)?;
        rows.push(StopTimeRow {
            trip: trips.ids.find(row, trip_id)?,
            sequence: row.number(stop_sequence)?,
            stop,
            arrival_s: arrival_s.or(departure_s).unwrap_or(NO_TIME),
            departure_s: departure_s.or(arrival_s).unwrap_or(NO_TIME),
            shape_distance: row.optional_distance(shape_distance)?.unwrap_or(f32::NAN),
            pickup_type: boarding_rule(row, pickup_type)?,
            drop_off_type: boarding_rule(row, drop_off_type)?,
        });
        Ok(())
    })?;
    rows.sort_unstable_by_key(|row| (row.trip, row.sequence));

    let mut patterns: HashMap<PatternKey, u32> = HashMap::new();
    let mut stop_sequences: HashMap<Vec<u32>, u32> = HashMap::new();
    let mut trips_of_row = vec![0..0; trips.rows.len()];
    let mut trips_with_a_ride = 0;
    timetable.stop_times.reserve_exact(rows.len());
    timetable.trips.reserve_exact(trips.rows.len());
    for trip_rows in rows.chunk_by_mut(|left, right| left.trip == right.trip) {
        if trip_rows.len() < 2 {
            continue;
        }
        trips_with_a_ride += 1;
        let trip_index = trip_rows[0].trip;
        fill_empty_times(trip_rows, &timetable.stops)
            .and_then(|()| check_order(trip_rows))
            .map_err(|problem| FeedError::Trip {
                feed: feed.clone(),
                trip_id: trips.ids.id_of(trip_index),
                problem,
            })?;

        let trip = &trips.rows[trip_index as usize];
        let pattern = *patterns
            .entry(PatternKey::new(trip, trip_rows))
            .or_insert_with(|| {
                timetable.patterns.push(Arc::new(StopPattern {
                    route: trip.route,
                    shape: trip.shape,
                    stops: trip_rows.iter().map(pattern_stop).collect(),
                }));
                index_u32(timetable.patterns.len() - 1)
            });
        let sequences: Vec<u32> = trip_rows.iter().map(|row| row.sequence).collect();
        let stop_sequences = *stop_sequences.entry(sequences).or_insert_with_key(|key| {
            timetable.stop_sequences.push(key.clone());
            index_u32(timetable.stop_sequences.len() - 1)
        });
        let first_stop_time = index_u32(timetable.stop_times.len());
        timetable
            .stop_times
            .extend(trip_rows.iter().map(|row| StopTime {
                arrival_s: row.arrival_s.cast_signed(),
                departure_s: row.departure_s.cast_signed(),
            }));

        let last_arrival_s = trip_rows[trip_rows.len() - 1].arrival_s.cast_signed();
        let first_trip = index_u32(timetable.trips.len());
        let mut add_trip = |shift_s: i32, headway_s: Option<u32>| {
            timetable.latest_time_s = timetable.latest_time_s.max(last_arrival_s + shift_s);
            timetable.trips.push(Trip {
                pattern,
                service: trip.service,
                headsign: trip.headsign.clone(),
                stop_sequences,
                first_stop_time,
                shift_s,
                headway_s,
                wheelchair_access: trip.wheelchair_access,
            });
        };
        match frequencies.get(&trip_index) {
            None => add_trip(0, None),
            Some(frequencies) => {
                for frequency in frequencies {
                    for start_s in
                        (frequency.start_s..frequency.end_s).step_by(frequency.headway_s as usize)
                    {
                        add_trip(
                            start_s.cast_signed() - trip_rows[0].departure_s.cast_signed(),
                            frequency.is_approximate.then_some(frequency.headway_s),
                        );
                    }
                }
            }
        }
        trips_of_row[trip_index as usize] = first_trip..index_u32(timetable.trips.len());
    }
    Ok(ReadStopTimes {
        trips_of_row,
        trips_under_two_stops: trips.rows.len() - trips_with_a_ride,
        pickup_window_rows,
    })
}

#[derive(PartialEq, Eq, Hash)]
struct PatternKey {
    route: u32,
    shape: Option<u32>,
    stops: Vec<(u32, u8, u8, u32)>,
}

impl PatternKey {
    fn new(trip: &TripRow, rows: &[StopTimeRow]) -> Self {
        Self {
            route: trip.route,
            shape: trip.shape,
            stops: rows
                .iter()
                .map(|row| {
                    let distance_bits = row.shape_distance.to_bits();
                    (row.stop, row.pickup_type, row.drop_off_type, distance_bits)
                })
                .collect(),
        }
    }
}

fn pattern_stop(row: &StopTimeRow) -> PatternStop {
    PatternStop {
        stop: row.stop,
        pickup_type: row.pickup_type,
        drop_off_type: row.drop_off_type,
        shape_distance: (!row.shape_distance.is_nan()).then_some(row.shape_distance),
        is_skipped: false,
    }
}

fn fill_empty_times(rows: &mut [StopTimeRow], stops: &[Stop]) -> Result<(), String> {
    let timed: Vec<usize> = (0..rows.len())
        .filter(|&position| rows[position].arrival_s != NO_TIME)
        .collect();
    if timed.first() != Some(&0) || timed.last() != Some(&(rows.len() - 1)) {
        return Err("the first or the last stop has no time".to_string());
    }
    for ends in timed.windows(2) {
        let between = &mut rows[ends[0]..=ends[1]];
        if between.len() == 2 {
            continue;
        }
        let mut length_m = 0.0;
        let metres_from_start: Vec<f64> = between
            .windows(2)
            .map(|pair| {
                let coord = |row: &StopTimeRow| stops[row.stop as usize].coord;
                length_m += coord(&pair[0]).distance_to(coord(&pair[1]));
                length_m
            })
            .collect();
        let start_s = f64::from(between[0].departure_s);
        let duration_s = f64::from(between[between.len() - 1].arrival_s) - start_s;
        let last = between.len() - 1;
        for (row, metres) in between[1..last].iter_mut().zip(metres_from_start) {
            let fraction = if length_m > 0.0 {
                metres / length_m
            } else {
                0.0
            };
            let time_s = (start_s + duration_s * fraction).round() as u32;
            row.arrival_s = time_s;
            row.departure_s = time_s;
        }
    }
    Ok(())
}

fn check_order(rows: &[StopTimeRow]) -> Result<(), String> {
    for row in rows {
        if row.departure_s < row.arrival_s {
            return Err(format!(
                "the departure at stop_sequence {} is before the arrival",
                row.sequence
            ));
        }
    }
    for pair in rows.windows(2) {
        let (row, next) = (&pair[0], &pair[1]);
        if next.sequence == row.sequence {
            return Err(format!("stop_sequence {} occurs twice", row.sequence));
        }
        if next.arrival_s < row.departure_s {
            return Err(format!(
                "the arrival at stop_sequence {} is before the departure at {}",
                next.sequence, row.sequence
            ));
        }
        if next.shape_distance < row.shape_distance {
            return Err(format!(
                "shape_dist_traveled decreases at stop_sequence {}",
                next.sequence
            ));
        }
    }
    Ok(())
}

fn read_transfers(
    archive: &mut FeedArchive,
    places: &Places,
    timetable: &mut Timetable,
) -> Result<usize, FeedError> {
    let Some(table) = archive.optional_table("transfers.txt")? else {
        return Ok(0);
    };
    let from_stop_id = table.column("from_stop_id")?;
    let to_stop_id = table.column("to_stop_id")?;
    let transfer_type = table.optional_column("transfer_type");
    let min_transfer_time = table.optional_column("min_transfer_time");
    let limits = [
        table.optional_column("from_route_id"),
        table.optional_column("to_route_id"),
        table.optional_column("from_trip_id"),
        table.optional_column("to_trip_id"),
    ];
    let stops_of = |row: &Row, column: Column| -> Result<(Vec<u32>, usize), FeedError> {
        let id = row.text(column)?;
        if let Some(&platform) = places.platform_ids.index_of.get(id) {
            let stop = places.platforms[platform as usize].stop;
            return Ok((stop.into_iter().collect(), 0));
        }
        let station = places.station_ids.find(row, column)?;
        let platforms = places
            .platforms
            .iter()
            .filter(|platform| platform.station == Some(station))
            .filter_map(|platform| platform.stop);
        Ok((platforms.collect(), 1))
    };

    let mut skipped_route_or_trip_transfers = 0;
    let mut transfers_by_station_count = Vec::new();
    table.for_each_row(|row| {
        if limits
            .iter()
            .any(|&limit| row.optional_text(limit).is_some())
        {
            skipped_route_or_trip_transfers += 1;
            return Ok(());
        }
        let rule = match row.optional_text(transfer_type) {
            None | Some("0") => TransferRule::Recommended,
            Some("1") => TransferRule::VehicleWaits,
            Some("2") => TransferRule::MinimumTime(row.number(min_transfer_time)?),
            Some("3") => TransferRule::NotPossible,
            Some(_) => return Err(row.invalid(transfer_type)),
        };
        let (from_stops, from_stations) = stops_of(row, from_stop_id)?;
        let (to_stops, to_stations) = stops_of(row, to_stop_id)?;
        for &from in &from_stops {
            for &to in &to_stops {
                let transfer = Transfer { from, to, rule };
                transfers_by_station_count.push((from_stations + to_stations, transfer));
            }
        }
        Ok(())
    })?;
    // gtfs gives a row for two platforms priority over a row for their stations
    transfers_by_station_count.sort_by_key(|&(station_count, _)| Reverse(station_count));
    timetable.transfers.extend(
        transfers_by_station_count
            .into_iter()
            .map(|(_, transfer)| transfer),
    );
    Ok(skipped_route_or_trip_transfers)
}

#[derive(Default)]
struct FeedInfo {
    publisher: Option<String>,
    version: Option<String>,
}

fn read_feed_info(archive: &mut FeedArchive) -> Result<FeedInfo, FeedError> {
    let mut info = FeedInfo::default();
    if let Some(table) = archive.optional_table("feed_info.txt")? {
        let publisher = table.optional_column("feed_publisher_name");
        let version = table.optional_column("feed_version");
        table.for_each_row(|row| {
            info = FeedInfo {
                publisher: row.optional_text(publisher).map(str::to_string),
                version: row.optional_text(version).map(str::to_string),
            };
            Ok(())
        })?;
    }
    Ok(info)
}
