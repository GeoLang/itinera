use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant, SystemTime};

use itinera_core::ContractionHierarchy;
use itinera_graph::{Graph, SpeedProfile, road_class_name};
use itinera_match::{RoadNetwork, RoadSegment};
use itinera_transit::TransitNetwork;
use tokio::sync::Semaphore;
use uuid::Uuid;

const UNNAMED_ROAD: &str = "unnamed";

/// Shared application state for the HTTP server.
#[derive(Clone)]
pub struct AppState {
    pub graph: Arc<Graph>,
    pub profile: SpeedProfile,
    /// Optional pre-built contraction hierarchy for fast queries.
    pub ch: Option<Arc<ContractionHierarchy>>,
    /// The graph rebuilt as matcher segments, for `POST /match`.
    pub road_network: Arc<RoadNetwork>,
    pub routing_permits: Arc<Semaphore>,
    pub network_analysis_permits: Arc<Semaphore>,
    pub(crate) transit: Option<Arc<RwLock<TransitFeeds>>>,
}

#[derive(Default)]
pub(crate) struct TransitFeeds {
    pub network: Option<Arc<TransitNetwork>>,
    pub load_error: Option<String>,
}

#[derive(Debug, PartialEq)]
struct FeedFile {
    path: PathBuf,
    size: u64,
    modified: SystemTime,
}

fn feeds_in(directory: &Path) -> Result<Vec<FeedFile>, String> {
    let unreadable = |error| format!("cannot list {}: {error}", directory.display());
    let mut feeds = Vec::new();
    for entry in std::fs::read_dir(directory).map_err(unreadable)? {
        let path = entry.map_err(unreadable)?.path();
        if path.extension().is_some_and(|extension| extension == "zip") {
            let metadata = path.metadata().map_err(unreadable)?;
            feeds.push(FeedFile {
                size: metadata.len(),
                modified: metadata.modified().map_err(unreadable)?,
                path,
            });
        }
    }
    if feeds.is_empty() {
        return Err(format!("no .zip feed in {}", directory.display()));
    }
    feeds.sort_by(|first, second| first.path.cmp(&second.path));
    Ok(feeds)
}

fn load_network(feeds: &[FeedFile], graph: &Graph) -> Result<TransitNetwork, String> {
    let start = Instant::now();
    let paths: Vec<PathBuf> = feeds.iter().map(|feed| feed.path.clone()).collect();
    let network = TransitNetwork::load(&paths, graph).map_err(|error| error.to_string())?;
    tracing::info!("loaded {paths:?} in {:.1?}", start.elapsed());
    Ok(network)
}

impl AppState {
    #[must_use]
    pub fn new(graph: Graph, profile: SpeedProfile) -> Self {
        let road_network = Arc::new(road_network_from_graph(&graph, &profile));
        let core_count = std::thread::available_parallelism().map_or(1, |count| count.get());
        Self {
            graph: Arc::new(graph),
            profile,
            ch: None,
            road_network,
            routing_permits: Arc::new(Semaphore::new(core_count)),
            // network analysis can take seconds, half the cores keep answering routes
            network_analysis_permits: Arc::new(Semaphore::new(core_count.div_ceil(2))),
            transit: None,
        }
    }

    pub fn with_ch(mut self, ch: ContractionHierarchy) -> Result<Self, String> {
        if !ch.was_built_from(&self.graph) {
            return Err(
                "the contraction hierarchy was built from another graph, run `itinera preprocess` \
                 on this one"
                    .to_string(),
            );
        }
        self.ch = Some(Arc::new(ch));
        Ok(self)
    }

    pub fn with_feeds_loading_from(
        mut self,
        directory: &Path,
        check_every: Duration,
    ) -> Result<Self, String> {
        let mut listed = Ok(feeds_in(directory)?);
        let transit = Arc::new(RwLock::new(TransitFeeds::default()));
        self.transit = Some(transit.clone());
        let graph = self.graph.clone();
        let directory = directory.to_path_buf();
        std::thread::spawn(move || {
            loop {
                let loaded = listed
                    .as_ref()
                    .map_err(String::clone)
                    .and_then(|feeds| load_network(feeds, &graph));
                {
                    let mut transit = transit.write().expect("no code panics with this lock");
                    match loaded {
                        Ok(network) => {
                            transit.network = Some(Arc::new(network));
                            transit.load_error = None;
                        }
                        Err(error) => {
                            tracing::error!("transit feeds not loaded: {error}");
                            transit.load_error = Some(error);
                        }
                    }
                }
                listed = loop {
                    std::thread::sleep(check_every);
                    let now = feeds_in(&directory);
                    if now != listed {
                        break now;
                    }
                };
            }
        });
        Ok(self)
    }
}

/// One matcher segment per road, geometry in [lon, lat] order.
fn road_network_from_graph(graph: &Graph, profile: &SpeedProfile) -> RoadNetwork {
    let mut segments = Vec::new();

    // osm imports give every road one edge per direction
    for edge in graph
        .edges
        .iter()
        .filter(|edge| !edge.runs_against_way && edge.distance_m > 0.0)
        .filter(|edge| profile.speed_on(edge) > 0.0)
    {
        let (Some(from), Some(to)) = (graph.node_coord(edge.from), graph.node_coord(edge.to))
        else {
            continue;
        };

        let mut geometry = Vec::with_capacity(edge.geometry.len() + 2);
        geometry.push([from.lon, from.lat]);
        geometry.extend(edge.geometry.iter().map(|coord| [coord.lon, coord.lat]));
        geometry.push([to.lon, to.lat]);

        segments.push(RoadSegment {
            id: Uuid::new_v4(),
            name: edge
                .name
                .clone()
                .unwrap_or_else(|| UNNAMED_ROAD.to_string()),
            road_class: road_class_name(edge.road_class).to_string(),
            geometry,
            average_speed_kmh: edge.distance_m * 3.6 / profile.seconds_along(edge),
            oneway: edge.oneway,
        });
    }

    RoadNetwork::new(segments)
}
