use std::collections::{HashMap, HashSet};
use std::io::BufRead;
use std::ops::RangeInclusive;

use itinera_graph::{
    BoundingBox, Coord, DrivingConditions, Edge, Graph, Node, NodeId, TravelMode, TravelModes,
    TurnRestriction,
};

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
        let mut current_node: Option<(i64, Vec<(String, String)>)> = None;
        let mut in_way = false;
        let mut in_relation = false;
        let mut current_way: Option<OsmWay> = None;
        let mut current_relation: Option<OsmRelationBuilder> = None;

        for line in reader.lines() {
            let line = line?;
            let trimmed = line.trim();

            if trimmed.starts_with("<bounds ") {
                self.declared_bounds = parse_bounds(trimmed);
            }
            // Parse <node> elements
            else if trimmed.starts_with("<node ") {
                if let Some((id, lat, lon)) = parse_node_attrs(trimmed) {
                    self.osm_nodes.insert(id, Coord::new(lat, lon));
                    current_node = (!trimmed.ends_with("/>")).then(|| (id, Vec::new()));
                }
            } else if trimmed.starts_with("</node>") {
                if let Some((id, tags)) = current_node.take() {
                    self.signals_and_stop_signs
                        .extend(signal_or_stop_sign(&tags).map(|facing| (id, facing)));
                }
            } else if let Some((_, tags)) = &mut current_node {
                tags.extend(parse_tag(trimmed));
            }
            // Parse <way> elements
            else if trimmed.starts_with("<way ") {
                in_way = true;
                let way_id = extract_attr(trimmed, "id")
                    .and_then(|s| s.parse::<i64>().ok())
                    .unwrap_or(0);
                current_way = Some(OsmWay {
                    way_id,
                    node_refs: Vec::new(),
                    tags: Vec::new(),
                    highway: String::new(),
                });
            } else if trimmed == "</way>" || trimmed.starts_with("</way>") {
                in_way = false;
                if let Some(way) = current_way.take()
                    && !way.highway.is_empty()
                    && highway_to_road_class(&way.highway) > 0
                {
                    self.ways.push(way);
                }
            }
            // Parse <relation> elements (for turn restrictions)
            else if trimmed.starts_with("<relation ") {
                in_relation = true;
                current_relation = Some(OsmRelationBuilder::new());
            } else if trimmed == "</relation>" || trimmed.starts_with("</relation>") {
                in_relation = false;
                if let Some(rel) = current_relation.take()
                    && let Some(restriction) = rel.build()
                {
                    self.restrictions.push(restriction);
                }
            } else if in_way {
                if let Some(ref mut way) = current_way {
                    if trimmed.starts_with("<nd ") {
                        if let Some(ref_id) = parse_nd_ref(trimmed) {
                            way.node_refs.push(ref_id);
                        }
                    } else if trimmed.starts_with("<tag ")
                        && let Some((k, v)) = parse_tag(trimmed)
                    {
                        if k == "highway" {
                            way.highway = v.clone();
                        }
                        way.tags.push((k, v));
                    }
                }
            } else if in_relation && let Some(ref mut rel) = current_relation {
                if trimmed.starts_with("<member ") {
                    let member_type = extract_attr(trimmed, "type").unwrap_or_default();
                    let member_ref = extract_attr(trimmed, "ref")
                        .and_then(|s| s.parse::<i64>().ok())
                        .unwrap_or(0);
                    let role = extract_attr(trimmed, "role").unwrap_or_default();

                    match (member_type.as_str(), role.as_str()) {
                        ("way", "from") => rel.from_way = Some(member_ref),
                        ("way", "to") => rel.to_way = Some(member_ref),
                        ("node", "via") => rel.via_node = Some(member_ref),
                        _ => {}
                    }
                } else if trimmed.starts_with("<tag ")
                    && let Some((k, v)) = parse_tag(trimmed)
                {
                    if k == "type" {
                        rel.relation_type = Some(v);
                    } else if k == "restriction" {
                        rel.restriction = Some(v);
                    } else if k == "except" {
                        rel.except = Some(v);
                    }
                }
            }
        }

        Ok(())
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

/// Builder for parsing OSM relation elements into turn restrictions.
struct OsmRelationBuilder {
    from_way: Option<i64>,
    to_way: Option<i64>,
    via_node: Option<i64>,
    relation_type: Option<String>,
    restriction: Option<String>,
    except: Option<String>,
}

impl OsmRelationBuilder {
    fn new() -> Self {
        Self {
            from_way: None,
            to_way: None,
            via_node: None,
            relation_type: None,
            restriction: None,
            except: None,
        }
    }

    fn build(self) -> Option<OsmRestriction> {
        // Only process turn restriction relations
        let rel_type = self.relation_type.as_deref()?;
        if rel_type != "restriction" {
            return None;
        }

        let restriction = self.restriction?;
        let from_way = self.from_way?;
        let to_way = self.to_way?;
        let via_node = self.via_node?;

        Some(OsmRestriction {
            from_way,
            to_way,
            via_node,
            restriction_type: restriction,
            except: self.except,
        })
    }
}

/// Parse id, lat, lon from a <node> element.
fn parse_node_attrs(line: &str) -> Option<(i64, f64, f64)> {
    let id = extract_attr(line, "id")?.parse::<i64>().ok()?;
    let lat = extract_attr(line, "lat")?.parse::<f64>().ok()?;
    let lon = extract_attr(line, "lon")?.parse::<f64>().ok()?;
    Some((id, lat, lon))
}

// <bounds minlat=".." minlon=".." maxlat=".." maxlon=".."/>
fn parse_bounds(line: &str) -> Option<BoundingBox> {
    let corner = |attr: &str| extract_attr(line, attr)?.parse::<f64>().ok();
    Some(BoundingBox::from_corners(
        corner("minlat")?,
        corner("minlon")?,
        corner("maxlat")?,
        corner("maxlon")?,
    ))
}

/// Parse ref from <nd ref="..."/>.
fn parse_nd_ref(line: &str) -> Option<i64> {
    extract_attr(line, "ref")?.parse::<i64>().ok()
}

/// Parse k,v from <tag k="..." v="..."/>.
fn parse_tag(line: &str) -> Option<(String, String)> {
    let k = extract_attr(line, "k")?;
    let v = extract_attr(line, "v")?;
    Some((k, v))
}

/// Extract an XML attribute value.
fn extract_attr(line: &str, attr: &str) -> Option<String> {
    let pattern = format!("{attr}=\"");
    let start = line.find(&pattern)? + pattern.len();
    let rest = &line[start..];
    let end = rest.find('"')?;
    Some(rest[..end].to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use itinera_graph::SpeedProfile;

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

    #[test]
    fn test_extract_attr() {
        let line = r#"<node id="12345" lat="48.8" lon="2.3"/>"#;
        assert_eq!(extract_attr(line, "id"), Some("12345".to_string()));
        assert_eq!(extract_attr(line, "lat"), Some("48.8".to_string()));
    }
}
