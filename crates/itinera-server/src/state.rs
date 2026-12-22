use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::Instant;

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
    pub(crate) transit: Option<Arc<TransitLoad>>,
}

pub(crate) type TransitLoad = OnceLock<Result<TransitNetwork, String>>;

fn feeds_in(directory: &Path) -> Result<Vec<PathBuf>, String> {
    let unreadable = |error| format!("cannot list {}: {error}", directory.display());
    let mut feeds = Vec::new();
    for entry in std::fs::read_dir(directory).map_err(unreadable)? {
        let path = entry.map_err(unreadable)?.path();
        if path.extension().is_some_and(|extension| extension == "zip") {
            feeds.push(path);
        }
    }
    if feeds.is_empty() {
        return Err(format!("no .zip feed in {}", directory.display()));
    }
    feeds.sort();
    Ok(feeds)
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

    pub fn with_feeds_loading_from(mut self, directory: &Path) -> Result<Self, String> {
        let feeds = feeds_in(directory)?;
        let load = Arc::new(TransitLoad::new());
        self.transit = Some(load.clone());
        let graph = self.graph.clone();
        std::thread::spawn(move || {
            load.get_or_init(|| {
                let start = Instant::now();
                let loaded = TransitNetwork::load(&feeds, &graph).map_err(|e| e.to_string());
                match &loaded {
                    Ok(_) => tracing::info!("loaded {feeds:?} in {:.1?}", start.elapsed()),
                    Err(error) => tracing::error!("transit feeds not loaded: {error}"),
                }
                loaded
            });
        });
        Ok(self)
    }
}

/// One matcher segment per road, geometry in [lon, lat] order.
fn road_network_from_graph(graph: &Graph, profile: &SpeedProfile) -> RoadNetwork {
    let mut segments = Vec::new();

    // osm imports give every road one edge per direction
    for edge in graph.edges.iter().filter(|edge| !edge.runs_against_way) {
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
            speed_limit_kmh: profile.speed_for_class(edge.road_class),
            oneway: edge.oneway,
        });
    }

    RoadNetwork::new(segments)
}
