use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};

use itinera_graph::{Coord, DrivingConditions, Edge, Graph, Node, NodeId, TravelModes};
use zip::write::SimpleFileOptions;

const METRES_PER_DEGREE: f64 = 111_194.926_644_558_74;

pub fn at(east_m: f64, north_m: f64) -> Coord {
    Coord::new(north_m / METRES_PER_DEGREE, east_m / METRES_PER_DEGREE)
}

pub fn straight_road() -> Graph {
    let junction_count = 41;
    let nodes = (0..junction_count)
        .map(|id| Node {
            id: NodeId(id),
            coord: at(f64::from(id) * 500.0, 0.0),
            osm_id: i64::from(id),
        })
        .collect();
    let edges = (1..junction_count)
        .flat_map(|id| [(id - 1, id), (id, id - 1)])
        .map(|(from, to)| Edge {
            from: NodeId(from),
            to: NodeId(to),
            distance_m: 500.0,
            duration_s: 0.0,
            way_id: 1,
            road_class: 5,
            driving_conditions: DrivingConditions::default(),
            oneway: false,
            runs_against_way: from > to,
            open_to: TravelModes::ALL,
            name: Some("Equator Road".to_string()),
            geometry: Vec::new(),
        })
        .collect();
    Graph::build(nodes, edges)
}

pub struct FeedText {
    files: BTreeMap<&'static str, String>,
}

impl FeedText {
    pub fn standard() -> Self {
        let mut feed = Self {
            files: BTreeMap::new(),
        };
        feed.set(
            "agency.txt",
            "agency_id,agency_name,agency_url,agency_timezone
1,Equator Transit,https://example.com,America/Toronto",
        );
        feed.set_stops(&[
            ("A", 0.0),
            ("B", 5_000.0),
            ("C", 10_000.0),
            ("D", 10_250.0),
            ("E", 15_000.0),
        ]);
        feed.set(
            "routes.txt",
            "route_id,agency_id,route_short_name,route_long_name,route_type,route_color
1,1,1,West,3,DA251D
2,1,2,East,0,
3,1,3,Slow,3,",
        );
        feed.set(
            "calendar.txt",
            "service_id,monday,tuesday,wednesday,thursday,friday,saturday,sunday,start_date,end_date
weekdays,1,1,1,1,1,0,0,20261220,20270102",
        );
        feed.set(
            "feed_info.txt",
            "feed_publisher_name,feed_publisher_url,feed_lang,feed_version
Equator Transit,https://example.com,en,v1",
        );
        feed.set("trips.txt", "route_id,service_id,trip_id,trip_headsign");
        feed.set(
            "stop_times.txt",
            "trip_id,arrival_time,departure_time,stop_id,stop_sequence",
        );
        for (first, second, third) in [
            ("08:00:00", "08:10:00", "08:20:00"),
            ("08:10:00", "08:20:00", "08:30:00"),
            ("08:20:00", "08:30:00", "08:40:00"),
        ] {
            feed.add_trip("1", &[("A", first), ("B", second), ("C", third)]);
        }
        for (departure, arrival) in [
            ("08:22:00", "08:32:00"),
            ("08:23:00", "08:33:00"),
            ("08:24:00", "08:34:00"),
            ("08:32:00", "08:42:00"),
        ] {
            feed.add_trip("2", &[("D", departure), ("E", arrival)]);
        }
        feed.add_trip("3", &[("A", "08:05:00"), ("E", "08:50:00")]);
        feed
    }

    pub fn set(&mut self, file: &'static str, text: &str) {
        self.files.insert(file, format!("{text}\n"));
    }

    pub fn remove(&mut self, file: &'static str) {
        self.files.remove(file).unwrap();
    }

    pub fn set_stops(&mut self, stops: &[(&str, f64)]) {
        let rows: Vec<String> = stops
            .iter()
            .map(|(id, east_m)| format!("{id},{id} Street,0,{:.12}", at(*east_m, 0.0).lon))
            .collect();
        self.set(
            "stops.txt",
            &format!("stop_id,stop_name,stop_lat,stop_lon\n{}", rows.join("\n")),
        );
    }

    pub fn add_trip(&mut self, route: &str, stop_times: &[(&str, &str)]) -> String {
        self.add_trip_on("weekdays", route, stop_times)
    }

    pub fn add_trip_on(
        &mut self,
        service: &str,
        route: &str,
        stop_times: &[(&str, &str)],
    ) -> String {
        let trips = self.files.get_mut("trips.txt").unwrap();
        let trip = format!("trip-{}", trips.lines().count());
        trips.push_str(&format!(
            "{route},{service},{trip},Route {route} headsign\n"
        ));
        let rows = self.files.get_mut("stop_times.txt").unwrap();
        for (sequence, (stop, time)) in stop_times.iter().enumerate() {
            rows.push_str(&format!("{trip},{time},{time},{stop},{sequence}\n"));
        }
        trip
    }

    pub fn write_zip(&self, directory: &Path, name: &str) -> PathBuf {
        let path = directory.join(name);
        let mut archive = zip::ZipWriter::new(std::fs::File::create(&path).unwrap());
        let options =
            SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
        for (file, text) in &self.files {
            archive.start_file(*file, options).unwrap();
            archive.write_all(text.as_bytes()).unwrap();
        }
        archive.finish().unwrap();
        path
    }
}
