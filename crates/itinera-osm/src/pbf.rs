use std::path::Path;

use osmpbf::{BlobDecode, BlobReader, Element, ElementReader, HeaderBBox, RelMemberType};

use itinera_graph::{BoundingBox, Coord, Graph};

use crate::error::OsmError;
use crate::parser::{ImportStats, OsmImporter, OsmRelation, OsmWay};
use crate::tags::{highway_to_road_class, signal_or_stop_sign};

impl OsmImporter {
    fn record_signal_or_stop_sign<'tags>(
        &mut self,
        node_id: i64,
        tags: impl Iterator<Item = (&'tags str, &'tags str)>,
    ) {
        let tags: Vec<(String, String)> = tags
            .map(|(key, value)| (key.to_string(), value.to_string()))
            .collect();
        self.signals_and_stop_signs
            .extend(signal_or_stop_sign(&tags).map(|facing| (node_id, facing)));
    }
}

/// Parse an OSM PBF file and build a routing graph.
pub fn parse_pbf(path: &Path) -> Result<(Graph, ImportStats), OsmError> {
    let mut importer = OsmImporter::new();
    importer.declared_bounds = read_declared_bounds(path)?;
    let reader = ElementReader::from_path(path)
        .map_err(|e| OsmError::Io(std::io::Error::other(e.to_string())))?;

    reader
        .for_each(|element| match element {
            Element::Node(node) => {
                importer
                    .osm_nodes
                    .insert(node.id(), Coord::new(node.lat(), node.lon()));
                importer.record_signal_or_stop_sign(node.id(), node.tags());
            }
            Element::DenseNode(node) => {
                importer
                    .osm_nodes
                    .insert(node.id(), Coord::new(node.lat(), node.lon()));
                importer.record_signal_or_stop_sign(node.id(), node.tags());
            }
            Element::Way(way) => {
                let tags: Vec<(String, String)> = way
                    .tags()
                    .map(|(k, v)| (k.to_string(), v.to_string()))
                    .collect();

                let highway = tags
                    .iter()
                    .find(|(k, _)| k == "highway")
                    .map(|(_, v)| v.clone())
                    .unwrap_or_default();

                if !highway.is_empty() && highway_to_road_class(&highway) > 0 {
                    importer.ways.push(OsmWay {
                        way_id: way.id(),
                        node_refs: way.refs().collect(),
                        tags,
                        highway,
                    });
                }
            }
            Element::Relation(rel) => {
                let mut relation = OsmRelation::default();
                for (key, value) in rel.tags() {
                    relation.add_tag(key, value);
                }
                for member in rel.members() {
                    let role = member.role().unwrap_or("");
                    match member.member_type {
                        RelMemberType::Way => relation.add_way(role, member.member_id),
                        RelMemberType::Node => relation.add_node(role, member.member_id),
                        RelMemberType::Relation => {}
                    }
                }
                importer.restrictions.extend(relation.restrictions());
            }
        })
        .map_err(|e| OsmError::Io(std::io::Error::other(e.to_string())))?;

    importer.build_graph()
}

fn read_declared_bounds(path: &Path) -> Result<Option<BoundingBox>, OsmError> {
    let mut blobs = BlobReader::from_path(path).map_err(to_io_error)?;
    let Some(blob) = blobs.next() else {
        return Ok(None);
    };
    match blob.map_err(to_io_error)?.decode().map_err(to_io_error)? {
        BlobDecode::OsmHeader(header) => Ok(header.bbox().as_ref().map(bbox_from_header)),
        _ => Ok(None),
    }
}

fn bbox_from_header(bbox: &HeaderBBox) -> BoundingBox {
    BoundingBox::from_corners(bbox.top, bbox.left, bbox.bottom, bbox.right)
}

fn to_io_error(error: osmpbf::Error) -> OsmError {
    OsmError::Io(std::io::Error::other(error.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use itinera_graph::{DirectedWay, Edge, NodeId, TravelMode};

    const MONACO_LEFT: f64 = 7.40;
    const MONACO_RIGHT: f64 = 7.45;
    const MONACO_TOP: f64 = 43.76;
    const MONACO_BOTTOM: f64 = 43.71;

    fn push_varint(mut value: u64, out: &mut Vec<u8>) {
        loop {
            let byte = u8::try_from(value & 0x7f).unwrap();
            value >>= 7;
            if value == 0 {
                out.push(byte);
                return;
            }
            out.push(byte | 0x80);
        }
    }

    fn varint_field(field_number: u64, value: u64) -> Vec<u8> {
        let mut bytes = Vec::new();
        push_varint(field_number << 3, &mut bytes);
        push_varint(value, &mut bytes);
        bytes
    }

    fn zigzag(value: i64) -> u64 {
        ((value << 1) ^ (value >> 63)) as u64
    }

    fn zigzag_field(field_number: u64, degrees: f64) -> Vec<u8> {
        varint_field(field_number, zigzag((degrees * 1e9) as i64))
    }

    fn length_delimited_field(field_number: u64, value: &[u8]) -> Vec<u8> {
        let mut bytes = Vec::new();
        push_varint((field_number << 3) | 2, &mut bytes);
        push_varint(value.len() as u64, &mut bytes);
        bytes.extend_from_slice(value);
        bytes
    }

    fn packed_field(field_number: u64, values: &[u64]) -> Vec<u8> {
        let mut packed = Vec::new();
        for &value in values {
            push_varint(value, &mut packed);
        }
        length_delimited_field(field_number, &packed)
    }

    fn delta_field(field_number: u64, ids: &[i64]) -> Vec<u8> {
        let mut previous = 0;
        let mut deltas = Vec::new();
        for &id in ids {
            deltas.push(zigzag(id - previous));
            previous = id;
        }
        packed_field(field_number, &deltas)
    }

    fn file_block(blob_type: &[u8], contents: &[u8]) -> Vec<u8> {
        let mut blob = length_delimited_field(1, contents);
        blob.extend(varint_field(2, contents.len() as u64));

        let mut blob_header = length_delimited_field(1, blob_type);
        blob_header.extend(varint_field(3, blob.len() as u64));

        let mut block = Vec::new();
        block.extend((blob_header.len() as u32).to_be_bytes());
        block.extend(blob_header);
        block.extend(blob);
        block
    }

    // a PBF file holding nothing but an OSMHeader blob
    fn header_only_pbf(with_bbox: bool) -> Vec<u8> {
        let mut header_block = Vec::new();
        if with_bbox {
            let mut bbox = zigzag_field(1, MONACO_LEFT);
            bbox.extend(zigzag_field(2, MONACO_RIGHT));
            bbox.extend(zigzag_field(3, MONACO_TOP));
            bbox.extend(zigzag_field(4, MONACO_BOTTOM));
            header_block.extend(length_delimited_field(1, &bbox));
        }
        header_block.extend(length_delimited_field(4, b"OsmSchema-V0.6"));

        file_block(b"OSMHeader", &header_block)
    }

    fn pbf_node(id: i64, lat: f64, lon: f64, keys: &[u64], values: &[u64]) -> Vec<u8> {
        // pbf nodes count in units of 100 nanodegrees
        let units = |degrees: f64| zigzag((degrees * 1e7).round() as i64);
        let mut node = varint_field(1, zigzag(id));
        node.extend(packed_field(2, keys));
        node.extend(packed_field(3, values));
        node.extend(varint_field(8, units(lat)));
        node.extend(varint_field(9, units(lon)));
        length_delimited_field(1, &node)
    }

    fn pbf_way(id: u64, keys: &[u64], values: &[u64], node_refs: &[i64]) -> Vec<u8> {
        let mut way = varint_field(1, id);
        way.extend(packed_field(2, keys));
        way.extend(packed_field(3, values));
        way.extend(delta_field(8, node_refs));
        length_delimited_field(3, &way)
    }

    fn restriction(id: u64, tags: [&[u64]; 2], roles: &[u64], members: [&[i64]; 2]) -> Vec<u8> {
        let [keys, values] = tags;
        let [member_ids, member_types] = members;
        let member_types: Vec<u64> = member_types.iter().map(|&kind| kind as u64).collect();
        let mut relation = varint_field(1, id);
        relation.extend(packed_field(2, keys));
        relation.extend(packed_field(3, values));
        relation.extend(packed_field(8, roles));
        relation.extend(delta_field(9, member_ids));
        relation.extend(packed_field(10, &member_types));
        length_delimited_field(4, &relation)
    }

    fn data_block(strings: &[&str], groups: &[Vec<u8>]) -> Vec<u8> {
        let string_table: Vec<u8> = strings
            .iter()
            .flat_map(|string| length_delimited_field(1, string.as_bytes()))
            .collect();
        let mut block = length_delimited_field(1, &string_table);
        for group in groups {
            block.extend(length_delimited_field(2, group));
        }
        file_block(b"OSMData", &block)
    }

    fn one_road() -> Vec<u8> {
        let mut nodes = pbf_node(1, 43.72, 7.41, &[], &[]);
        nodes.extend(pbf_node(2, 43.73, 7.42, &[], &[]));
        let ways = pbf_way(100, &[1], &[2], &[1, 2]);
        data_block(&["", "highway", "primary"], &[nodes, ways])
    }

    fn parse_written_pbf(name: &str, contents: &[u8]) -> Graph {
        let path =
            std::env::temp_dir().join(format!("itinera-{}-{name}.osm.pbf", std::process::id()));
        std::fs::write(&path, contents).unwrap();
        let (graph, _) = parse_pbf(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        graph
    }

    #[test]
    fn the_header_bbox_becomes_the_graph_coverage() {
        let graph = parse_written_pbf("with-bbox", &[header_only_pbf(true), one_road()].concat());

        let coverage = graph.coverage().unwrap();
        assert!((coverage.min_lon - MONACO_LEFT).abs() < 1e-9);
        assert!((coverage.max_lon - MONACO_RIGHT).abs() < 1e-9);
        assert!((coverage.min_lat - MONACO_BOTTOM).abs() < 1e-9);
        assert!((coverage.max_lat - MONACO_TOP).abs() < 1e-9);
    }

    #[test]
    fn a_header_without_a_bbox_leaves_the_graph_without_one() {
        let graph = parse_written_pbf("no-bbox", &[header_only_pbf(false), one_road()].concat());

        assert!(graph.declared_bounds.is_none());
    }

    #[test]
    fn ways_and_turn_restrictions_of_a_pbf_reach_the_graph() {
        let strings = [
            "",
            "highway",
            "primary",
            "oneway",
            "-1",
            "type",
            "restriction",
            "no_left_turn",
            "from",
            "via",
            "to",
            "except",
            "bicycle",
            "traffic_signals",
        ];
        let [
            highway,
            primary,
            oneway,
            minus_one,
            type_key,
            restriction,
            no_left_turn,
        ] = [1, 2, 3, 4, 5, 6, 7];
        let [from, via, to] = [8, 9, 10];
        let [except, bicycle, traffic_signals] = [11, 12, 13];
        let [node_member, way_member] = [0, 1];

        let mut nodes = pbf_node(1, 48.00, 2.00, &[], &[]);
        nodes.extend(pbf_node(2, 48.01, 2.01, &[], &[]));
        nodes.extend(pbf_node(3, 48.00, 2.02, &[highway], &[traffic_signals]));
        nodes.extend(pbf_node(4, 48.00, 2.03, &[], &[]));

        let mut ways = pbf_way(100, &[highway, oneway], &[primary, minus_one], &[1, 2, 3]);
        ways.extend(pbf_way(101, &[highway], &[primary], &[3, 4]));

        let relations = self::restriction(
            1000,
            [
                &[type_key, restriction, except],
                &[restriction, no_left_turn, bicycle],
            ],
            &[from, via, to],
            [&[101, 3, 100], &[way_member, node_member, way_member]],
        );
        let block = data_block(&strings, &[nodes, ways, relations]);

        let graph = parse_written_pbf("roads", &[header_only_pbf(false), block].concat());

        assert_eq!(graph.num_nodes(), 3);
        assert_eq!(graph.num_edges(), 4);
        let osm_id = |id: NodeId| graph.nodes[id.0 as usize].osm_id;
        let bent_road: Vec<&Edge> = graph
            .edges
            .iter()
            .filter(|edge| edge.way_id == 100 && edge.open_to.contains(TravelMode::Car))
            .collect();
        assert_eq!(bent_road.len(), 1);
        assert_eq!(osm_id(bent_road[0].from), 3);
        assert_eq!(osm_id(bent_road[0].to), 1);
        assert_eq!(bent_road[0].geometry.len(), 1);
        assert!((bent_road[0].geometry[0].lat - 48.01).abs() < 1e-9);
        assert!((bent_road[0].geometry[0].lon - 2.01).abs() < 1e-9);

        for edge in &graph.edges {
            let signals = u8::from(osm_id(edge.to) == 3);
            assert_eq!(edge.driving_conditions.signals_and_stop_signs, signals);
        }

        let junction = bent_road[0].from;
        // way 101 starts at the junction, and way 100 is driven against its drawn direction
        let onto_bent_road = (DirectedWay::new(101, true), bent_road[0].directed_way());
        let off_bent_road = (DirectedWay::new(100, false), DirectedWay::new(101, false));
        let is_banned =
            |(from_way, to_way), mode| graph.turn_is_banned(junction, from_way, to_way, mode);
        assert!(is_banned(onto_bent_road, TravelMode::Car));
        assert!(!is_banned(off_bent_road, TravelMode::Car));
        assert!(!is_banned(onto_bent_road, TravelMode::Bicycle));
    }

    #[test]
    fn a_no_entry_with_two_from_ways_bans_both() {
        let strings = [
            "",
            "highway",
            "primary",
            "type",
            "restriction",
            "no_entry",
            "from",
            "via",
            "to",
        ];
        let mut nodes = pbf_node(1, 48.00, 2.00, &[], &[]);
        nodes.extend(pbf_node(2, 48.00, 2.01, &[], &[]));
        nodes.extend(pbf_node(3, 48.00, 2.02, &[], &[]));
        nodes.extend(pbf_node(4, 48.01, 2.01, &[], &[]));
        let mut ways = pbf_way(100, &[1], &[2], &[1, 2]);
        ways.extend(pbf_way(101, &[1], &[2], &[3, 2]));
        ways.extend(pbf_way(102, &[1], &[2], &[2, 4]));
        let relations = restriction(
            1000,
            [&[3, 4], &[4, 5]],
            &[6, 6, 7, 8],
            [&[100, 101, 2, 102], &[1, 1, 0, 1]],
        );
        let block = data_block(&strings, &[nodes, ways, relations]);

        let graph = parse_written_pbf("no-entry", &[header_only_pbf(false), block].concat());

        let junction = graph.nodes.iter().find(|node| node.osm_id == 2).unwrap();
        for way in [100, 101] {
            assert!(graph.turn_is_banned(
                junction.id,
                DirectedWay::new(way, false),
                DirectedWay::new(102, false),
                TravelMode::Car,
            ));
        }
    }

    #[test]
    fn a_flipped_header_bbox_still_sorts_into_min_and_max() {
        let flipped = HeaderBBox {
            left: 7.45,
            right: 7.40,
            top: 43.71,
            bottom: 43.76,
        };

        let bbox = bbox_from_header(&flipped);

        assert!((bbox.min_lon - 7.40).abs() < 1e-9);
        assert!((bbox.max_lon - 7.45).abs() < 1e-9);
        assert!((bbox.min_lat - 43.71).abs() < 1e-9);
        assert!((bbox.max_lat - 43.76).abs() < 1e-9);
    }
}
