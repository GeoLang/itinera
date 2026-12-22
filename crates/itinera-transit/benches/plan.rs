use std::path::PathBuf;
use std::time::{Duration, Instant};

use itinera_graph::{Coord, Graph};
use itinera_transit::{
    DEFAULT_MAX_WALK_S, TransitError, TransitNetwork, TripRequest, parse_local_time,
};

const PLAN_COUNT: usize = 1_000;

fn peak_memory_mb() -> u64 {
    let status = std::fs::read_to_string("/proc/self/status").unwrap();
    let peak_kb = status
        .lines()
        .find_map(|line| line.strip_prefix("VmHWM:"))
        .and_then(|line| line.trim().strip_suffix(" kB"));
    peak_kb.unwrap().trim().parse::<u64>().unwrap() / 1024
}

fn main() {
    let directory = PathBuf::from(std::env::var("ITINERA_TRANSIT_PROOF_DATA").unwrap());
    let graph_file = std::fs::read(directory.join("toronto.graph.bin")).unwrap();
    let graph = Graph::from_bytes(&graph_file).unwrap();
    drop(graph_file);
    println!("graph loaded, peak memory {} MB", peak_memory_mb());

    let start = Instant::now();
    let network = TransitNetwork::load(&[directory.join("toronto.zip")], &graph).unwrap();
    println!(
        "feed loaded in {:.1?}, peak memory {} MB",
        start.elapsed(),
        peak_memory_mb()
    );

    let in_the_city: Vec<Coord> = graph
        .nodes
        .iter()
        .map(|node| node.coord)
        .filter(|coord| {
            (43.65..43.74).contains(&coord.lat) && (-79.52..-79.28).contains(&coord.lon)
        })
        .collect();
    // a prime step spreads the pairs over the city, the same ones on every run
    let coord = |index: usize| in_the_city[index * 7_919 % in_the_city.len()];
    let mut plan_times: Vec<Duration> = Vec::with_capacity(PLAN_COUNT);
    let mut without_journey = 0;
    for index in 0..PLAN_COUNT {
        let hour = 6 + index % 17;
        let request = TripRequest {
            from: coord(2 * index),
            to: coord(2 * index + 1),
            departure: parse_local_time(&format!("2026-12-22T{hour:02}:{:02}", index % 60))
                .unwrap(),
            max_walk_s: DEFAULT_MAX_WALK_S,
        };
        let start = Instant::now();
        let planned = network.plan(&graph, &request);
        let elapsed = start.elapsed();
        if index == 0 {
            println!("first plan, which builds the day's timetable, {elapsed:.1?}");
        }
        match planned {
            Ok(_) => {}
            Err(TransitError::NoJourney) => without_journey += 1,
            Err(error) => panic!("{error}"),
        }
        plan_times.push(elapsed);
    }
    plan_times.sort();
    println!(
        "{PLAN_COUNT} plans, median {:.1?}, 95th percentile {:.1?}, longest {:.1?}, {without_journey} without a journey",
        plan_times[PLAN_COUNT / 2],
        plan_times[PLAN_COUNT * 95 / 100],
        plan_times[PLAN_COUNT - 1]
    );
    println!("peak memory {} MB", peak_memory_mb());
}
