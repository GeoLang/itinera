use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::io::BufRead;
use std::ops::RangeInclusive;
use std::str::FromStr;

use itinera_graph::{
    BoundingBox, Coord, DrivingConditions, Edge, Graph, Node, NodeId, TravelMode, TravelModes,
    TurnRestriction,
};
use quick_xml::events::{BytesStart, Event};
use quick_xml::{Reader, XmlVersion};

use crate::error::OsmError;
use crate::tags::{
    FacingTraffic, WayDirection, highway_to_road_class, is_street, modes_allowed_on_way,
    modes_bound_by_turn_restriction, signal_or_stop_sign, speed_limit_kmh, way_direction,
};

/// Statistics from an OSM import.
#[derive(Debug, Clone, Default)]
pub struct ImportStats {
    pub nodes_parsed: usize,
    pub ways_parsed: usize,
    pub edges_created: usize,
    pub nodes_in_graph: usize,
}

/// OSM road network importer.
///
/// Parses OSM XML data and produces a `Graph` suitable for routing.
pub struct OsmImporter {
    /// All parsed OSM nodes (id -> coord).
    pub(crate) osm_nodes: HashMap<i64, Coord>,
    pub(crate) signals_and_stop_signs: HashMap<i64, FacingTraffic>,
    /// Parsed ways.
    pub(crate) ways: Vec<OsmWay>,
    /// Parsed turn restrictions from relations.
    pub(crate) restrictions: Vec<OsmRestriction>,
    pub(crate) declared_bounds: Option<BoundingBox>,
}

pub(crate) struct OsmWay {
    pub(crate) way_id: i64,
    pub(crate) node_refs: Vec<i64>,
    pub(crate) tags: Vec<(String, String)>,
    pub(crate) highway: String,
}

pub(crate) struct OsmRestriction {
    pub(crate) from_way: i64,
    pub(crate) to_way: i64,
    pub(crate) via_node: i64,
    pub(crate) restriction_type: String,
    pub(crate) except: Option<String>,
}

const FIRST_CLASS_WITH_INTERSECTIONS: u8 = 3;
const SERVICE_ROAD_CLASS: u8 = 8;

fn intersections(ways: &[OsmWay]) -> HashSet<i64> {
    let mut streets_meeting: HashMap<i64, u32> = HashMap::new();
    for way in ways {
        if highway_to_road_class(&way.highway) >= SERVICE_ROAD_CLASS {
            continue;
        }
        for pair in way.node_refs.windows(2) {
            for &node_ref in pair {
                *streets_meeting.entry(node_ref).or_insert(0) += 1;
            }
        }
    }
    streets_meeting
        .into_iter()
        .filter(|&(_, streets)| streets >= 3)
        .map(|(node_ref, _)| node_ref)
        .collect()
}

fn start_and_end(segment: &RangeInclusive<usize>, travelled: WayDirection) -> (usize, usize) {
    match travelled {
        WayDirection::Backward => (*segment.end(), *segment.start()),
        WayDirection::Forward | WayDirection::Both => (*segment.start(), *segment.end()),
    }
}

fn stops_met(
    way: &OsmWay,
    street_junctions: &HashSet<i64>,
    travelled: WayDirection,
    signals_and_stop_signs: &HashMap<i64, FacingTraffic>,
) -> Vec<usize> {
    let last = way.node_refs.len().saturating_sub(1);
    let junctions: Vec<usize> = (0..=last)
        .filter(|&index| {
            index == 0 || index == last || street_junctions.contains(&way.node_refs[index])
        })
        .collect();
    let mut stops = Vec::new();
    for ends in junctions.windows(2) {
        let segment = ends[0]..=ends[1];
        let (start, end) = start_and_end(&segment, travelled);
        stops.extend(segment.filter(|&index| {
            let to_start = index.abs_diff(start);
            let to_end = index.abs_diff(end);
            index != start
                && match signals_and_stop_signs.get(&way.node_refs[index]) {
                    None => false,
                    Some(FacingTraffic::Along(faced)) => *faced == travelled,
                    Some(FacingTraffic::Unknown) => to_end <= to_start,
                }
        }));
    }
    stops
}

fn driving_conditions(
    way: &OsmWay,
    segment: &RangeInclusive<usize>,
    travelled: WayDirection,
    stops_met: &[usize],
    intersections: &HashSet<i64>,
) -> DrivingConditions {
    let (start, end) = start_and_end(segment, travelled);
    let stops = stops_met
        .iter()
        .filter(|&index| segment.contains(index) && *index != start)
        .count();
    DrivingConditions {
        speed_limit_kmh: speed_limit_kmh(&way.tags, travelled),
        is_ramp: way.highway.ends_with("_link"),
        signals_and_stop_signs: u8::try_from(stops).unwrap_or(u8::MAX),
        ends_at_intersection: highway_to_road_class(&way.highway) >= FIRST_CLASS_WITH_INTERSECTIONS
            && intersections.contains(&way.node_refs[end]),
    }
}

fn junctions<'ways>(ways: impl IntoIterator<Item = &'ways OsmWay>) -> HashSet<i64> {
    let mut node_usage: HashMap<i64, u32> = HashMap::new();
    for way in ways {
        for (i, &nref) in way.node_refs.iter().enumerate() {
            let count = node_usage.entry(nref).or_insert(0);
            // Endpoints always become graph nodes
            if i == 0 || i == way.node_refs.len() - 1 {
                *count += 2;
            } else {
                *count += 1;
            }
        }
    }
    node_usage
        .into_iter()
        .filter(|&(_, count)| count >= 2)
        .map(|(id, _)| id)
        .collect()
}

fn without_paths_apart_from_streets(ways: Vec<OsmWay>) -> Vec<OsmWay> {
    let is_open = |way: &OsmWay| {
        modes_allowed_on_way(&way.tags, &way.highway) != TravelModes::matching(|_| false)
    };
    let mut paths_at_node: HashMap<i64, Vec<usize>> = HashMap::new();
    for (index, way) in ways.iter().enumerate() {
        if !is_street(&way.highway) && is_open(way) {
            for &node in &way.node_refs {
                paths_at_node.entry(node).or_default().push(index);
            }
        }
    }

    let mut to_visit: Vec<usize> = ways
        .iter()
        .filter(|way| is_street(&way.highway))
        .filter(|way| {
            modes_allowed_on_way(&way.tags, &way.highway).contains(TravelMode::Pedestrian)
        })
        .flat_map(|street| &street.node_refs)
        .filter_map(|node| paths_at_node.remove(node))
        .flatten()
        .collect();
    let mut is_joined = vec![false; ways.len()];
    while let Some(path) = to_visit.pop() {
        if !std::mem::replace(&mut is_joined[path], true) {
            let next = ways[path]
                .node_refs
                .iter()
                .filter_map(|node| paths_at_node.remove(node));
            to_visit.extend(next.flatten());
        }
    }
    ways.into_iter()
        .zip(is_joined)
        .filter(|(way, is_joined)| *is_joined || is_street(&way.highway))
        .map(|(way, _)| way)
        .collect()
}

impl OsmImporter {
    #[must_use]
    pub fn new() -> Self {
        Self {
            osm_nodes: HashMap::new(),
            signals_and_stop_signs: HashMap::new(),
            ways: Vec::new(),
            restrictions: Vec::new(),
            declared_bounds: None,
        }
    }

    /// Parse OSM XML from a reader.
    pub fn parse_xml<R: BufRead>(&mut self, reader: R) -> Result<(), OsmError> {
        let mut reader = Reader::from_reader(reader);
        reader.config_mut().expand_empty_elements = true;
        let mut buffer = Vec::new();
        let mut open_element: Option<OpenElement> = None;

        loop {
            match reader.read_event_into(&mut buffer)? {
                Event::Start(tag) => match (tag.name().as_ref(), &mut open_element) {
                    ("node" | "way" | "relation", None) if is_deleted(&tag)? => {}
                    ("bounds", None) => self.declared_bounds = Some(parse_bounds(&tag)?),
                    ("node", None) => {
                        let id = parsed_attribute(&tag, "id")?;
                        let coord = Coord::new(
                            parsed_attribute(&tag, "lat")?,
                            parsed_attribute(&tag, "lon")?,
                        );
                        self.osm_nodes.insert(id, coord);
                        open_element = Some(OpenElement::Node {
                            id,
                            tags: Vec::new(),
                        });
                    }
                    ("way", None) => {
                        open_element = Some(OpenElement::Way(OsmWay {
                            way_id: parsed_attribute(&tag, "id")?,
                            node_refs: Vec::new(),
                            tags: Vec::new(),
                            highway: String::new(),
                        }));
                    }
                    ("relation", None) => {
                        open_element = Some(OpenElement::Relation(OsmRelation::default()));
                    }
                    ("tag", Some(element)) => {
                        element.add_tag(attribute(&tag, "k")?, attribute(&tag, "v")?);
                    }
                    ("nd", Some(OpenElement::Way(way))) => {
                        way.node_refs.push(parsed_attribute(&tag, "ref")?);
                    }
                    ("member", Some(OpenElement::Relation(relation))) => {
                        let id = parsed_attribute(&tag, "ref")?;
                        let role = attribute(&tag, "role")?;
                        match attribute(&tag, "type")?.as_str() {
                            "way" => relation.add_way(&role, id),
                            "node" => relation.add_node(&role, id),
                            _ => {}
                        }
                    }
                    _ => {}
                },
                Event::End(tag) => {
                    if matches!(tag.name().as_ref(), "node" | "way" | "relation") {
                        match open_element.take() {
                            Some(OpenElement::Node { id, tags }) => self
                                .signals_and_stop_signs
                                .extend(signal_or_stop_sign(&tags).map(|facing| (id, facing))),
                            Some(OpenElement::Way(way)) => {
                                if highway_to_road_class(&way.highway) > 0 {
                                    self.ways.push(way);
                                }
                            }
                            Some(OpenElement::Relation(relation)) => {
                                self.restrictions.extend(relation.restrictions());
                            }
                            None => {}
                        }
                    }
                }
                Event::Eof => return Ok(()),
                _ => {}
            }
            buffer.clear();
        }
    }

    /// Build a routing graph from the parsed OSM data.
    pub fn build_graph(mut self) -> Result<(Graph, ImportStats), OsmError> {
        let mut stats = ImportStats {
            nodes_parsed: self.osm_nodes.len(),
            ways_parsed: self.ways.len(),
            ..Default::default()
        };

        self.ways = without_paths_apart_from_streets(self.ways);

        // Determine which nodes are intersections (referenced by multiple ways or are endpoints)
        let mut graph_node_osm_ids: Vec<i64> = junctions(&self.ways).into_iter().collect();
        // HashMap order changes on each run, and a saved contraction hierarchy refers to node ids
        graph_node_osm_ids.sort_unstable();

        // Assign internal IDs
        let mut osm_to_internal: HashMap<i64, u32> = HashMap::new();
        let mut nodes = Vec::new();

        for osm_id in graph_node_osm_ids {
            if let Some(&coord) = self.osm_nodes.get(&osm_id) {
                let id = nodes.len() as u32;
                osm_to_internal.insert(osm_id, id);
                nodes.push(Node {
                    id: NodeId(id),
                    coord,
                    osm_id,
                });
            }
        }

        stats.nodes_in_graph = nodes.len();

        let intersections = intersections(&self.ways);
        let street_junctions: HashSet<i64> =
            junctions(self.ways.iter().filter(|way| is_street(&way.highway)))
                .into_iter()
                .filter(|node_ref| self.osm_nodes.contains_key(node_ref))
                .collect();

        // Build edges from ways
        let mut edges = Vec::new();

        for way in &self.ways {
            let road_class = highway_to_road_class(&way.highway);
            if road_class == 0 {
                continue;
            }

            let direction = way_direction(&way.tags, &way.highway);
            let oneway = direction != WayDirection::Both;
            let allowed_modes = modes_allowed_on_way(&way.tags, &way.highway);
            let modes_travelling = |travelled: WayDirection| {
                let with_traffic = !oneway || direction == travelled;
                TravelModes::matching(|mode| {
                    allowed_modes.contains(mode) && (with_traffic || mode == TravelMode::Pedestrian)
                })
            };
            let open_along_way = modes_travelling(WayDirection::Forward);
            let open_against_way = modes_travelling(WayDirection::Backward);
            let name: Option<String> = way
                .tags
                .iter()
                .find(|(k, _)| k == "name")
                .map(|(_, v)| v.clone());

            let way_id = way.way_id;

            let stops_met = |travelled| {
                stops_met(
                    way,
                    &street_junctions,
                    travelled,
                    &self.signals_and_stop_signs,
                )
            };
            let stops_met_along_way = stops_met(WayDirection::Forward);
            let stops_met_against_way = stops_met(WayDirection::Backward);

            // Split way into segments between graph nodes
            let mut segment_start = 0;
            for i in 1..way.node_refs.len() {
                let nref = way.node_refs[i];
                let is_graph_node = osm_to_internal.contains_key(&nref);
                let is_last = i == way.node_refs.len() - 1;

                if is_graph_node || is_last {
                    let from_osm = way.node_refs[segment_start];
                    let to_osm = nref;

                    if let (Some(&from_id), Some(&to_id)) =
                        (osm_to_internal.get(&from_osm), osm_to_internal.get(&to_osm))
                    {
                        let known_points: Vec<Coord> = way.node_refs[segment_start..=i]
                            .iter()
                            .filter_map(|node_ref| self.osm_nodes.get(node_ref).copied())
                            .collect();
                        let distance_m: f64 = known_points
                            .windows(2)
                            .map(|pair| pair[0].distance_to(pair[1]))
                            .sum();
                        let bends = &known_points[1..known_points.len() - 1];

                        let conditions = |travelled, stops_met| {
                            driving_conditions(
                                way,
                                &(segment_start..=i),
                                travelled,
                                stops_met,
                                &intersections,
                            )
                        };

                        edges.push(Edge {
                            from: NodeId(from_id),
                            to: NodeId(to_id),
                            distance_m,
                            duration_s: 0.0, // Computed from profile at query time
                            way_id,
                            road_class,
                            driving_conditions: conditions(
                                WayDirection::Forward,
                                &stops_met_along_way,
                            ),
                            oneway,
                            runs_against_way: false,
                            open_to: open_along_way,
                            name: name.clone(),
                            geometry: bends.to_vec(),
                        });
                        edges.push(Edge {
                            from: NodeId(to_id),
                            to: NodeId(from_id),
                            distance_m,
                            duration_s: 0.0,
                            way_id,
                            road_class,
                            driving_conditions: conditions(
                                WayDirection::Backward,
                                &stops_met_against_way,
                            ),
                            oneway,
                            runs_against_way: true,
                            open_to: open_against_way,
                            name: name.clone(),
                            geometry: bends.iter().rev().copied().collect(),
                        });
                    }

                    segment_start = i;
                }
            }
        }

        if edges.is_empty() {
            return Err(OsmError::NoRoads);
        }
        stats.edges_created = edges.len();
        let mut graph = Graph::build(nodes, edges);
        graph.declared_bounds = self.declared_bounds;

        // Add turn restrictions
        for restriction in &self.restrictions {
            if let Some(&via_internal) = osm_to_internal.get(&restriction.via_node) {
                let restriction_type = if restriction.restriction_type.starts_with("no_") {
                    itinera_graph::turn::RestrictionType::No
                } else if restriction.restriction_type.starts_with("only_") {
                    itinera_graph::turn::RestrictionType::Only
                } else {
                    continue;
                };

                graph.add_restriction(TurnRestriction {
                    via_node: NodeId(via_internal),
                    from_way: restriction.from_way,
                    to_way: restriction.to_way,
                    restriction_type,
                    is_straight_on: restriction.restriction_type.ends_with("_straight_on"),
                    applies_to: modes_bound_by_turn_restriction(restriction.except.as_deref()),
                });
            }
        }

        Ok((graph, stats))
    }
}

impl Default for OsmImporter {
    fn default() -> Self {
        Self::new()
    }
}

enum OpenElement {
    Node {
        id: i64,
        tags: Vec<(String, String)>,
    },
    Way(OsmWay),
    Relation(OsmRelation),
}

impl OpenElement {
    fn add_tag(&mut self, key: String, value: String) {
        match self {
            Self::Node { tags, .. } => tags.push((key, value)),
            Self::Way(way) => {
                if key == "highway" {
                    way.highway.clone_from(&value);
                }
                way.tags.push((key, value));
            }
            Self::Relation(relation) => relation.add_tag(&key, &value),
        }
    }
}

#[derive(Default)]
pub(crate) struct OsmRelation {
    from_ways: Vec<i64>,
    to_ways: Vec<i64>,
    via_node: Option<i64>,
    is_restriction: bool,
    restriction_type: Option<String>,
    except: Option<String>,
}

impl OsmRelation {
    pub(crate) fn add_tag(&mut self, key: &str, value: &str) {
        match key {
            "type" => self.is_restriction = value == "restriction",
            "restriction" => self.restriction_type = Some(value.to_string()),
            "except" => self.except = Some(value.to_string()),
            _ => {}
        }
    }

    pub(crate) fn add_way(&mut self, role: &str, way_id: i64) {
        match role {
            "from" => self.from_ways.push(way_id),
            "to" => self.to_ways.push(way_id),
            _ => {}
        }
    }

    pub(crate) fn add_node(&mut self, role: &str, node_id: i64) {
        if role == "via" {
            self.via_node = Some(node_id);
        }
    }

    pub(crate) fn restrictions(self) -> Vec<OsmRestriction> {
        let (true, Some(restriction_type), Some(via_node)) =
            (self.is_restriction, self.restriction_type, self.via_node)
        else {
            return Vec::new();
        };
        // osm allows several from ways in a no_entry and several to ways in a no_exit
        self.from_ways
            .iter()
            .flat_map(|&from_way| self.to_ways.iter().map(move |&to_way| (from_way, to_way)))
            .map(|(from_way, to_way)| OsmRestriction {
                from_way,
                to_way,
                via_node,
                restriction_type: restriction_type.clone(),
                except: self.except.clone(),
            })
            .collect()
    }
}

fn parse_bounds(tag: &BytesStart) -> Result<BoundingBox, OsmError> {
    Ok(BoundingBox::from_corners(
        parsed_attribute(tag, "minlat")?,
        parsed_attribute(tag, "minlon")?,
        parsed_attribute(tag, "maxlat")?,
        parsed_attribute(tag, "maxlon")?,
    ))
}

fn invalid_attribute(tag: &BytesStart, name: &str) -> OsmError {
    OsmError::InvalidAttribute {
        name: name.to_string(),
        tag: tag.to_string(),
    }
}

fn parsed_attribute<T: FromStr>(tag: &BytesStart, name: &str) -> Result<T, OsmError> {
    attribute(tag, name)?
        .parse()
        .map_err(|_| invalid_attribute(tag, name))
}

fn attribute(tag: &BytesStart, name: &str) -> Result<String, OsmError> {
    optional_attribute(tag, name)?.ok_or_else(|| invalid_attribute(tag, name))
}

fn is_deleted(tag: &BytesStart) -> Result<bool, OsmError> {
    // josm keeps deleted objects in its files until they are uploaded
    Ok(optional_attribute(tag, "action")?.as_deref() == Some("delete"))
}

fn optional_attribute(tag: &BytesStart, name: &str) -> Result<Option<String>, OsmError> {
    let attribute = tag
        .try_get_attribute(name)
        .map_err(quick_xml::Error::from)?;
    let value = attribute
        .map(|attribute| attribute.normalized_value(XmlVersion::Implicit1_0))
        .transpose()?;
    Ok(value.map(Cow::into_owned))
}

#[cfg(test)]
mod tests {
    use super::*;
    use itinera_graph::{DirectedWay, SpeedProfile};

    const SAMPLE_OSM: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<osm version="0.6">
  <node id="1" lat="48.8566" lon="2.3522"/>
  <node id="2" lat="48.8606" lon="2.3376"/>
  <node id="3" lat="48.8570" lon="2.3450"/>
  <node id="4" lat="48.8738" lon="2.2950"/>
  <way id="100">
    <nd ref="1"/>
    <nd ref="3"/>
    <nd ref="2"/>
    <tag k="highway" v="primary"/>
    <tag k="name" v="Rue de Rivoli"/>
  </way>
  <way id="101">
    <nd ref="2"/>
    <nd ref="4"/>
    <tag k="highway" v="motorway"/>
    <tag k="name" v="Avenue des Champs-Élysées"/>
  </way>
</osm>"#;

    #[test]
    fn test_parse_and_build() {
        let mut importer = OsmImporter::new();
        importer.parse_xml(SAMPLE_OSM.as_bytes()).unwrap();

        let (graph, stats) = importer.build_graph().unwrap();

        assert_eq!(stats.nodes_parsed, 4);
        assert_eq!(stats.ways_parsed, 2);
        assert!(stats.nodes_in_graph >= 3);
        assert!(stats.edges_created >= 3); // 2 forward from way1 (bidirectional=4) + 1 forward from motorway
        assert!(graph.num_nodes() >= 3);
    }

    const BOUNDED_OSM: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<osm version="0.6">
  <bounds minlat="48.8000" minlon="2.2000" maxlat="48.9000" maxlon="2.4000"/>
  <node id="1" lat="48.8566" lon="2.3522"/>
  <node id="2" lat="48.8606" lon="2.3376"/>
  <way id="100">
    <nd ref="1"/>
    <nd ref="2"/>
    <tag k="highway" v="primary"/>
  </way>
</osm>"#;

    fn graph_from(xml: &str) -> Graph {
        let mut importer = OsmImporter::new();
        importer.parse_xml(xml.as_bytes()).unwrap();
        importer.build_graph().unwrap().0
    }

    #[test]
    fn the_bounds_element_becomes_the_graph_coverage() {
        let coverage = graph_from(BOUNDED_OSM).coverage().unwrap();

        assert_eq!(coverage.min_lat, 48.8);
        assert_eq!(coverage.max_lat, 48.9);
        assert_eq!(coverage.min_lon, 2.2);
        assert_eq!(coverage.max_lon, 2.4);
    }

    #[test]
    fn a_file_without_bounds_falls_back_to_the_nodes() {
        let graph = graph_from(SAMPLE_OSM);

        assert!(graph.declared_bounds.is_none());
        assert!(
            graph
                .coverage()
                .unwrap()
                .contains(Coord::new(48.8566, 2.3522))
        );
    }

    fn edges_open_to(graph: &Graph, mode: TravelMode) -> Vec<&Edge> {
        graph
            .edges
            .iter()
            .filter(|edge| edge.open_to.contains(mode))
            .collect()
    }

    fn osm_id(graph: &Graph, id: NodeId) -> i64 {
        graph.nodes[id.0 as usize].osm_id
    }

    const BENT_ROAD_NODES: &str = r#"
  <node id="1" lat="48.00" lon="2.00"/>
  <node id="2" lat="48.01" lon="2.01"/>
  <node id="3" lat="48.02" lon="2.01"/>
  <node id="4" lat="48.00" lon="2.02"/>"#;

    fn bent_road(oneway_tag: &str) -> Graph {
        graph_from(&format!(
            r#"<osm version="0.6">{BENT_ROAD_NODES}
  <way id="100">
    <nd ref="1"/>
    <nd ref="2"/>
    <nd ref="3"/>
    <nd ref="4"/>
    <tag k="highway" v="residential"/>
    {oneway_tag}
  </way>
</osm>"#
        ))
    }

    #[test]
    fn a_way_with_oneway_minus_one_is_only_driven_from_its_last_node_to_its_first() {
        let graph = bent_road(r#"<tag k="oneway" v="-1"/>"#);

        let car_edges = edges_open_to(&graph, TravelMode::Car);
        assert_eq!(car_edges.len(), 1);
        let edge = car_edges[0];
        assert_eq!(osm_id(&graph, edge.from), 4);
        assert_eq!(osm_id(&graph, edge.to), 1);
        assert!(edge.oneway);
        assert_eq!(
            edge.geometry,
            vec![Coord::new(48.02, 2.01), Coord::new(48.01, 2.01)]
        );
    }

    #[test]
    fn a_one_way_street_is_open_both_ways_on_foot_only() {
        for oneway_tag in [
            r#"<tag k="oneway" v="yes"/>"#,
            r#"<tag k="oneway" v="-1"/>"#,
        ] {
            let graph = bent_road(oneway_tag);

            for (mode, edge_count) in [
                (TravelMode::Car, 1),
                (TravelMode::Truck, 1),
                (TravelMode::Bicycle, 1),
                (TravelMode::Pedestrian, 2),
            ] {
                assert_eq!(edges_open_to(&graph, mode).len(), edge_count, "{mode:?}");
            }
        }
    }

    #[test]
    fn a_private_road_is_closed_to_every_mode_in_both_directions() {
        let graph = bent_road(r#"<tag k="access" v="private"/>"#);

        for mode in [TravelMode::Car, TravelMode::Pedestrian] {
            assert!(edges_open_to(&graph, mode).is_empty());
        }
    }

    #[test]
    fn a_road_with_a_missing_shape_node_runs_straight_between_the_nodes_around_it() {
        let graph = graph_from(
            r#"<osm version="0.6">
  <node id="1" lat="48.00" lon="2.00"/>
  <node id="3" lat="48.02" lon="2.01"/>
  <node id="4" lat="48.00" lon="2.02"/>
  <way id="100">
    <nd ref="1"/>
    <nd ref="2"/>
    <nd ref="3"/>
    <nd ref="4"/>
    <tag k="highway" v="residential"/>
  </way>
</osm>"#,
        );

        let expected_m = 2.0 * Coord::new(48.00, 2.00).distance_to(Coord::new(48.02, 2.01));
        assert_eq!(graph.edges.len(), 2);
        for edge in &graph.edges {
            assert!((edge.distance_m - expected_m).abs() < 0.01);
            assert_eq!(edge.geometry, vec![Coord::new(48.02, 2.01)]);
        }
    }

    #[test]
    fn importing_a_file_twice_gives_the_same_node_ids() {
        let mut xml = String::from("<osm version=\"0.6\">\n");
        for way in 1..=20 {
            let (start, end) = (way * 10, way * 10 + 1);
            for node in [start, end] {
                xml.push_str(&format!("<node id=\"{node}\" lat=\"48.0\" lon=\"2.0\"/>\n"));
            }
            xml.push_str(&format!(
                "<way id=\"{way}\">\n<nd ref=\"{start}\"/>\n<nd ref=\"{end}\"/>\n\
                 <tag k=\"highway\" v=\"residential\"/>\n</way>\n"
            ));
        }
        xml.push_str("</osm>\n");

        let (first, second) = (graph_from(&xml), graph_from(&xml));

        assert_eq!(first.num_nodes(), 40);
        assert_eq!(first.nodes, second.nodes);
    }

    #[test]
    fn a_no_u_turn_on_one_way_leaves_driving_straight_on_open() {
        let graph = graph_from(
            r#"<osm version="0.6">
  <node id="1" lat="48.00" lon="2.00"/>
  <node id="2" lat="48.00" lon="2.01"/>
  <node id="3" lat="48.00" lon="2.02"/>
  <node id="4" lat="48.01" lon="2.01"/>
  <way id="100">
    <nd ref="1"/>
    <nd ref="2"/>
    <nd ref="3"/>
    <tag k="highway" v="primary"/>
  </way>
  <way id="101">
    <nd ref="2"/>
    <nd ref="4"/>
    <tag k="highway" v="primary"/>
  </way>
  <relation id="1000">
    <member type="way" ref="100" role="from"/>
    <member type="node" ref="2" role="via"/>
    <member type="way" ref="100" role="to"/>
    <tag k="type" v="restriction"/>
    <tag k="restriction" v="no_u_turn"/>
    <tag k="except" v="bicycle"/>
  </relation>
</osm>"#,
        );
        let edge_between = |from: i64, to: i64| {
            graph
                .edges
                .iter()
                .find(|edge| osm_id(&graph, edge.from) == from && osm_id(&graph, edge.to) == to)
                .unwrap()
        };
        let arriving = edge_between(1, 2);
        let is_banned = |leaving: &Edge, mode: TravelMode| {
            graph.turn_is_banned(
                arriving.to,
                arriving.directed_way(),
                leaving.directed_way(),
                mode,
            )
        };

        assert!(is_banned(edge_between(2, 1), TravelMode::Car));
        assert!(!is_banned(edge_between(2, 3), TravelMode::Car));
        assert!(!is_banned(edge_between(2, 4), TravelMode::Car));
        assert!(!is_banned(edge_between(2, 1), TravelMode::Bicycle));
        assert!(!is_banned(edge_between(2, 1), TravelMode::Pedestrian));
    }

    #[test]
    fn a_restriction_with_several_ways_on_one_side_bans_each_pair() {
        let graph = graph_from(
            r#"<osm version="0.6">
  <node id="1" lat="48.00" lon="2.00"/>
  <node id="2" lat="48.00" lon="2.01"/>
  <node id="3" lat="48.00" lon="2.02"/>
  <node id="4" lat="48.01" lon="2.01"/>
  <way id="100"><nd ref="1"/><nd ref="2"/><tag k="highway" v="primary"/></way>
  <way id="101"><nd ref="3"/><nd ref="2"/><tag k="highway" v="primary"/></way>
  <way id="102"><nd ref="2"/><nd ref="4"/><tag k="highway" v="primary"/></way>
  <relation id="1000">
    <member type="way" ref="100" role="from"/>
    <member type="way" ref="101" role="from"/>
    <member type="node" ref="2" role="via"/>
    <member type="way" ref="102" role="to"/>
    <tag k="type" v="restriction"/>
    <tag k="restriction" v="no_entry"/>
  </relation>
  <relation id="1001">
    <member type="way" ref="102" role="from"/>
    <member type="node" ref="2" role="via"/>
    <member type="way" ref="100" role="to"/>
    <member type="way" ref="101" role="to"/>
    <tag k="type" v="restriction"/>
    <tag k="restriction" v="no_exit"/>
  </relation>
</osm>"#,
        );

        let junction = graph.nodes.iter().find(|node| node.osm_id == 2).unwrap();
        let is_banned = |(from_way, from_against), (to_way, to_against)| {
            graph.turn_is_banned(
                junction.id,
                DirectedWay::new(from_way, from_against),
                DirectedWay::new(to_way, to_against),
                TravelMode::Car,
            )
        };
        for way in [100, 101] {
            assert!(is_banned((way, false), (102, false)), "from {way}");
            assert!(is_banned((102, true), (way, true)), "to {way}");
        }
        assert!(!is_banned((100, false), (101, true)));
    }

    #[test]
    fn single_quotes_entities_and_several_elements_on_a_line_are_read() {
        let graph = graph_from(
            "<?xml version='1.0' encoding='UTF-8'?>
<osm version='0.6' generator='JOSM'><bounds minlat='48.8' minlon='2.2' maxlat='48.9' maxlon='2.4'
   origin='test'/><node id='-1' action='modify' lat='48.85' lon='2.30'/><node id='2' lat='48.86' lon='2.31'/>
  <way id='-100'><nd ref='-1'/><nd ref='2'/>
    <tag k='highway' v='primary'/>
    <tag
      k='name' v='King&apos;s &amp; Queen&#39;s \"Road\"'/></way>
</osm>",
        );

        assert_eq!(graph.coverage().unwrap().max_lat, 48.9);
        assert_eq!(graph.num_edges(), 2);
        assert_eq!(graph.edges[0].way_id, -100);
        assert_eq!(
            graph.edges[0].name.as_deref(),
            Some("King's & Queen's \"Road\"")
        );
    }

    #[test]
    fn objects_deleted_in_josm_are_not_imported() {
        let graph = graph_from(
            "<osm version='0.6'>
  <node id='1' lat='48.00' lon='2.00'/>
  <node id='2' lat='48.00' lon='2.01'/>
  <node id='3' lat='48.00' lon='2.02'/>
  <node id='4' action='delete' lat='48.01' lon='2.01'><tag k='highway' v='stop'/></node>
  <way id='100' action='modify'><nd ref='1'/><nd ref='2'/><tag k='highway' v='primary'/></way>
  <way id='101'><nd ref='2'/><nd ref='3'/><tag k='highway' v='primary'/></way>
  <way id='102' action='delete'><nd ref='1'/><nd ref='3'/><tag k='highway' v='primary'/></way>
  <way id='103'><nd ref='3'/><nd ref='4'/><tag k='highway' v='primary'/></way>
  <relation id='1000' action='delete'>
    <member type='way' ref='100' role='from'/>
    <member type='node' ref='2' role='via'/>
    <member type='way' ref='101' role='to'/>
    <tag k='type' v='restriction'/>
    <tag k='restriction' v='no_straight_on'/>
  </relation>
</osm>",
        );

        let mut ways: Vec<i64> = graph.edges.iter().map(|edge| edge.way_id).collect();
        ways.sort_unstable();
        ways.dedup();
        assert_eq!(ways, [100, 101]);
        let junction = graph.nodes.iter().find(|node| node.osm_id == 2).unwrap();
        assert!(!graph.turn_is_banned(
            junction.id,
            DirectedWay::new(100, false),
            DirectedWay::new(101, false),
            TravelMode::Car,
        ));
    }

    #[test]
    fn a_file_without_roads_or_with_broken_xml_fails_the_import() {
        let error = |xml: &str| {
            let mut importer = OsmImporter::new();
            match importer.parse_xml(xml.as_bytes()) {
                Ok(()) => importer.build_graph().err().unwrap().to_string(),
                Err(error) => error.to_string(),
            }
        };

        let node = r#"<node id="1" lat="48.0" lon="2.0"/>"#;
        assert!(error(&format!("<osm>{node}</osm>")).contains("no roads"));
        assert!(error(&format!("<osm>{node}</way>")).contains("XML"));
        let bad_latitude = error(r#"<osm><node id="1" lat="north" lon="2.0"/></osm>"#);
        assert!(bad_latitude.contains("lat"), "{bad_latitude}");
    }

    #[test]
    fn both_directions_of_a_two_way_road_list_their_shape_points_in_travel_order() {
        let graph = bent_road("");
        let (first, second) = (Coord::new(48.01, 2.01), Coord::new(48.02, 2.01));

        assert_eq!(graph.edges.len(), 2);
        for edge in &graph.edges {
            let expected = match osm_id(&graph, edge.from) {
                1 => vec![first, second],
                4 => vec![second, first],
                other => panic!("edge starts at node {other}"),
            };
            assert_eq!(edge.geometry, expected);
            assert!(!edge.oneway);
        }
    }

    #[test]
    fn a_roundabout_without_a_oneway_tag_is_only_driven_as_drawn() {
        let graph = graph_from(
            r#"<osm version="0.6">
  <node id="1" lat="48.000" lon="2.000"/>
  <node id="2" lat="48.000" lon="2.001"/>
  <node id="3" lat="48.001" lon="2.001"/>
  <node id="4" lat="47.990" lon="2.001"/>
  <node id="5" lat="48.010" lon="2.001"/>
  <way id="100">
    <nd ref="1"/>
    <nd ref="2"/>
    <nd ref="3"/>
    <nd ref="1"/>
    <tag k="highway" v="primary"/>
    <tag k="junction" v="roundabout"/>
  </way>
  <way id="101">
    <nd ref="4"/>
    <nd ref="2"/>
    <tag k="highway" v="primary"/>
  </way>
  <way id="102">
    <nd ref="3"/>
    <nd ref="5"/>
    <tag k="highway" v="primary"/>
  </way>
</osm>"#,
        );

        let mut hops: Vec<(i64, i64)> = edges_open_to(&graph, TravelMode::Car)
            .into_iter()
            .filter(|edge| edge.way_id == 100)
            .map(|edge| (osm_id(&graph, edge.from), osm_id(&graph, edge.to)))
            .collect();
        hops.sort_unstable();

        assert_eq!(hops, vec![(1, 2), (2, 3), (3, 1)]);
    }

    #[test]
    fn signals_limits_and_intersections_reach_the_edges_that_meet_them() {
        // way 100 meets way 101 at node 3 and a driveway at node 2, and continues as way 102 at 4
        let graph = graph_from(
            r#"<osm version="0.6">
  <node id="1" lat="48.00" lon="2.00"/>
  <node id="2" lat="48.00" lon="2.01"/>
  <node id="21" lat="48.00" lon="2.015">
    <tag k="highway" v="traffic_signals"/>
    <tag k="traffic_signals:direction" v="forward"/>
  </node>
  <node id="3" lat="48.00" lon="2.02"/>
  <node id="4" lat="48.00" lon="2.03"/>
  <node id="5" lat="48.00" lon="2.04">
    <tag k="highway" v="stop"/>
  </node>
  <node id="6" lat="48.01" lon="2.02"/>
  <node id="7" lat="48.01" lon="2.01"/>
  <way id="100">
    <nd ref="1"/>
    <nd ref="2"/>
    <nd ref="21"/>
    <nd ref="3"/>
    <nd ref="4"/>
    <tag k="highway" v="secondary"/>
    <tag k="maxspeed:forward" v="50"/>
    <tag k="maxspeed:backward" v="70"/>
  </way>
  <way id="101">
    <nd ref="3"/>
    <nd ref="6"/>
    <tag k="highway" v="residential"/>
  </way>
  <way id="102">
    <nd ref="4"/>
    <nd ref="5"/>
    <tag k="highway" v="secondary_link"/>
  </way>
  <way id="103">
    <nd ref="2"/>
    <nd ref="7"/>
    <tag k="highway" v="service"/>
  </way>
</osm>"#,
        );
        let conditions = |from: i64, to: i64| {
            graph
                .edges
                .iter()
                .find(|edge| osm_id(&graph, edge.from) == from && osm_id(&graph, edge.to) == to)
                .unwrap()
                .driving_conditions
        };
        let expected = |limit, signals_and_stop_signs, ends_at_intersection| DrivingConditions {
            speed_limit_kmh: limit,
            is_ramp: false,
            signals_and_stop_signs,
            ends_at_intersection,
        };

        assert_eq!(conditions(1, 2), expected(Some(50.0), 0, false));
        assert_eq!(conditions(2, 3), expected(Some(50.0), 1, true));
        assert_eq!(conditions(3, 2), expected(Some(70.0), 0, false));
        assert_eq!(conditions(3, 4), expected(Some(50.0), 0, false));
        assert_eq!(conditions(6, 3), expected(None, 0, true));
        assert!(conditions(4, 5).is_ramp);
        assert_eq!(conditions(4, 5).signals_and_stop_signs, 1);
        assert_eq!(conditions(5, 4).signals_and_stop_signs, 0);
    }

    const CROSSED_STREET_NODES: &str = r#"<osm version="0.6">
  <node id="1" lat="48.0000" lon="2.000"/>
  <node id="2" lat="48.0000" lon="2.001"/>
  <node id="3" lat="48.0000" lon="2.002">
    <tag k="highway" v="traffic_signals"/>
  </node>
  <node id="4" lat="48.0000" lon="2.003"/>
  <node id="5" lat="48.0009" lon="2.001"/>
  <node id="6" lat="48.0009" lon="2.003"/>
  <node id="7" lat="48.0090" lon="2.001"/>
  <node id="8" lat="48.0090" lon="2.003"/>
  <way id="100">
    <nd ref="1"/>
    <nd ref="2"/>
    <nd ref="3"/>
    <nd ref="4"/>
    <tag k="highway" v="primary"/>
  </way>"#;

    const FOOTWAYS: &str = r#"
  <way id="200">
    <nd ref="2"/>
    <nd ref="5"/>
    <tag k="highway" v="footway"/>
  </way>
  <way id="201">
    <nd ref="5"/>
    <nd ref="6"/>
    <nd ref="3"/>
    <tag k="highway" v="steps"/>
  </way>
  <way id="202">
    <nd ref="7"/>
    <nd ref="8"/>
    <tag k="highway" v="footway"/>
  </way>
  <way id="203">
    <nd ref="7"/>
    <nd ref="4"/>
    <tag k="highway" v="path"/>
    <tag k="access" v="private"/>
  </way>"#;

    #[test]
    fn footways_split_a_street_without_changing_its_drive_time() {
        let street = graph_from(&format!("{CROSSED_STREET_NODES}</osm>"));
        let with_footways = graph_from(&format!("{CROSSED_STREET_NODES}{FOOTWAYS}</osm>"));

        for profile in [SpeedProfile::car(), SpeedProfile::truck()] {
            for runs_against_way in [false, true] {
                let seconds_along_street = |graph: &Graph| -> f64 {
                    graph
                        .edges
                        .iter()
                        .filter(|edge| edge.runs_against_way == runs_against_way)
                        .map(|edge| graph.edge_weight(edge, &profile))
                        .filter(|seconds| seconds.is_finite())
                        .sum()
                };
                let (before, after) = (
                    seconds_along_street(&street),
                    seconds_along_street(&with_footways),
                );
                assert!((before - after).abs() < 1e-9, "{before} and {after}");
            }
        }
        // nodes 2 and 3 split the street into three edges in each direction
        assert_eq!(edges_open_to(&with_footways, TravelMode::Car).len(), 6);
    }

    #[test]
    fn footways_that_no_street_leads_to_are_left_out() {
        let graph = graph_from(&format!("{CROSSED_STREET_NODES}{FOOTWAYS}</osm>"));

        let mut ways: Vec<(i64, u8)> = graph
            .edges
            .iter()
            .map(|edge| (edge.way_id, edge.road_class))
            .collect();
        ways.sort_unstable();
        ways.dedup();
        // way 202 is joined to the street by a private path only
        assert_eq!(ways, [(100, 3), (200, 10), (201, 11)]);
    }

    #[test]
    fn way_ends_missing_from_the_file_leave_no_gap_in_the_node_ids() {
        // ways 1 to 10 join two nodes in the file, ways 11 to 20 end at a node that is not in it
        let mut xml = String::from("<osm version=\"0.6\">\n");
        for way in 1..=20 {
            let (start, end) = (way * 10, way * 10 + 1);
            let lat = 48.0 + way as f64 * 0.01;
            xml.push_str(&format!(
                "<node id=\"{start}\" lat=\"{lat}\" lon=\"2.0\"/>\n"
            ));
            if way <= 10 {
                xml.push_str(&format!("<node id=\"{end}\" lat=\"{lat}\" lon=\"2.1\"/>\n"));
            }
            xml.push_str(&format!(
                "<way id=\"{way}\">\n<nd ref=\"{start}\"/>\n<nd ref=\"{end}\"/>\n\
                 <tag k=\"highway\" v=\"residential\"/>\n</way>\n"
            ));
        }
        xml.push_str("</osm>\n");

        let graph = graph_from(&xml);

        assert_eq!(graph.num_nodes(), 30);
        for (index, node) in graph.nodes.iter().enumerate() {
            assert_eq!(node.id, NodeId(index as u32));
            assert_eq!(
                graph.outgoing_edges(node.id).len(),
                usize::from(node.osm_id < 110)
            );
        }
        assert_eq!(graph.edges.len(), 20);
        for edge in &graph.edges {
            let from = graph.node_coord(edge.from).unwrap();
            let to = graph.node_coord(edge.to).unwrap();
            assert_eq!(from.lat, 48.0 + edge.way_id as f64 * 0.01);
            assert_eq!(to.lat, from.lat);
        }
    }
}
