//! HMM-based map matching using Viterbi algorithm.

use std::collections::HashMap;

use itinera_graph::Coord;
use uuid::Uuid;

use crate::geo::lon_lat_coord;
use crate::network::RoadNetwork;
use crate::types::{GpsPoint, MapMatchRequest, MapMatchResult, MatchedPoint, MatchedSegment};

const GPS_NOISE_SIGMA_M: f64 = 4.07;
const TRANSITION_BETA: f64 = 2.0;

// segment index, distance in metres and snapped point
type Candidate = (usize, f64, [f64; 2]);

/// Perform map matching on a GPS trace using a road network.
///
/// Uses a Hidden Markov Model with:
/// - Gaussian emission probabilities (GPS noise model)
/// - Exponential transition probabilities (route vs. GPS distance)
/// - Connectivity bonus for same-segment transitions
pub fn match_trace(request: &MapMatchRequest, network: &RoadNetwork) -> MapMatchResult {
    let n_points = request.trace.len();
    if n_points == 0 {
        return MapMatchResult {
            id: Uuid::new_v4(),
            matched_points: vec![],
            matched_route: vec![],
            confidence: 0.0,
            total_distance_m: 0.0,
            road_segments: vec![],
        };
    }

    // Collect candidates for each GPS point
    let all_candidates: Vec<Vec<Candidate>> = request
        .trace
        .iter()
        .map(|gps| network.candidates(gps.longitude, gps.latitude, request.search_radius_m))
        .collect();

    for (i, cands) in all_candidates.iter().enumerate() {
        if cands.is_empty() {
            tracing::debug!(point_index = i, "no road candidates within search radius");
        }
    }

    let mut best_sequence: Vec<Option<usize>> = Vec::with_capacity(n_points);
    for candidates in all_candidates.chunk_by(|left, right| left.is_empty() == right.is_empty()) {
        let start = best_sequence.len();
        let end = start + candidates.len();
        if candidates[0].is_empty() {
            best_sequence.resize(end, None);
        } else {
            let run = most_likely_candidates(&request.trace[start..end], candidates);
            best_sequence.extend(run.into_iter().map(Some));
        }
    }

    // Build result
    let mut matched_points = Vec::with_capacity(n_points);
    let mut route = Vec::with_capacity(n_points);
    let mut total_distance = 0.0;
    let mut segment_distances: HashMap<usize, f64> = HashMap::new();
    let mut confidence_sum = 0.0;
    let mut confidence_count = 0;

    for (t, gps) in request.trace.iter().enumerate() {
        if let Some(cand_idx) = best_sequence[t]
            && cand_idx < all_candidates[t].len()
        {
            let (seg_idx, dist, snap) = &all_candidates[t][cand_idx];
            let seg = &network.segments[*seg_idx];
            matched_points.push(MatchedPoint {
                original: [gps.longitude, gps.latitude],
                snapped: *snap,
                distance_from_road_m: *dist,
                road_name: Some(seg.name.clone()),
            });
            if let Some(previous) = route.last() {
                let d = lon_lat_coord(*previous).distance_to(lon_lat_coord(*snap));
                total_distance += d;
                *segment_distances.entry(*seg_idx).or_insert(0.0) += d;
            }
            route.push(*snap);

            let conf = (-0.5 * (dist / GPS_NOISE_SIGMA_M).powi(2)).exp();
            confidence_sum += conf;
            confidence_count += 1;
            continue;
        }
        matched_points.push(MatchedPoint {
            original: [gps.longitude, gps.latitude],
            snapped: [gps.longitude, gps.latitude],
            distance_from_road_m: 0.0,
            road_name: None,
        });
    }

    let confidence = if confidence_count > 0 {
        (confidence_sum / confidence_count as f64).clamp(0.0, 1.0)
    } else {
        0.0
    };

    let mut road_segments = Vec::new();
    for (seg_idx, dist_m) in &segment_distances {
        let seg = &network.segments[*seg_idx];
        let speed = seg.average_speed_kmh;
        let duration = if speed > 0.0 {
            dist_m / (speed * 1000.0 / 3600.0)
        } else {
            0.0
        };
        road_segments.push(MatchedSegment {
            road_name: seg.name.clone(),
            road_class: seg.road_class.clone(),
            distance_m: *dist_m,
            duration_secs: duration,
            speed_kmh: speed,
        });
    }
    road_segments.sort_by(|a, b| b.distance_m.partial_cmp(&a.distance_m).unwrap());

    MapMatchResult {
        id: Uuid::new_v4(),
        matched_points,
        matched_route: route,
        confidence,
        total_distance_m: total_distance,
        road_segments,
    }
}

fn most_likely_candidates(trace: &[GpsPoint], candidates: &[Vec<Candidate>]) -> Vec<usize> {
    let mut log_probs: Vec<f64> = candidates[0]
        .iter()
        .map(|(_, dist, _)| emission_log_prob(*dist))
        .collect();
    let mut previous_candidates: Vec<Vec<usize>> = Vec::with_capacity(trace.len());

    for t in 1..trace.len() {
        let gps_dist = Coord::new(trace[t - 1].latitude, trace[t - 1].longitude)
            .distance_to(Coord::new(trace[t].latitude, trace[t].longitude));

        let mut next_log_probs = Vec::with_capacity(candidates[t].len());
        let mut previous = Vec::with_capacity(candidates[t].len());
        for (segment, dist, snap) in &candidates[t] {
            let arrival_log_probs: Vec<f64> = candidates[t - 1]
                .iter()
                .zip(&log_probs)
                .map(|((previous_segment, _, previous_snap), log_prob)| {
                    let route_dist =
                        lon_lat_coord(*previous_snap).distance_to(lon_lat_coord(*snap));
                    let same_segment_bonus = if segment == previous_segment {
                        std::f64::consts::LN_2
                    } else {
                        0.0
                    };
                    log_prob + transition_log_prob(route_dist, gps_dist) + same_segment_bonus
                })
                .collect();
            let best = index_of_first_maximum(&arrival_log_probs);
            next_log_probs.push(arrival_log_probs[best] + emission_log_prob(*dist));
            previous.push(best);
        }
        log_probs = next_log_probs;
        previous_candidates.push(previous);
    }

    let mut sequence = vec![index_of_first_maximum(&log_probs)];
    for previous in previous_candidates.iter().rev() {
        sequence.push(previous[sequence[sequence.len() - 1]]);
    }
    sequence.reverse();
    sequence
}

fn index_of_first_maximum(values: &[f64]) -> usize {
    (1..values.len()).fold(0, |best, index| {
        if values[index] > values[best] {
            index
        } else {
            best
        }
    })
}

/// Gaussian emission log-probability.
fn emission_log_prob(distance_m: f64) -> f64 {
    -0.5 * (distance_m / GPS_NOISE_SIGMA_M).powi(2)
        - (GPS_NOISE_SIGMA_M * (2.0 * std::f64::consts::PI).sqrt()).ln()
}

/// Exponential transition log-probability.
fn transition_log_prob(route_dist: f64, gps_dist: f64) -> f64 {
    let diff = (route_dist - gps_dist).abs();
    -diff / TRANSITION_BETA - TRANSITION_BETA.ln()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::network::RoadNetwork;
    use crate::types::RoadSegment;

    #[test]
    fn test_map_match() {
        let network = RoadNetwork::demo();
        let req = MapMatchRequest {
            trace: vec![
                GpsPoint {
                    latitude: 37.7749,
                    longitude: -122.4194,
                    timestamp: Some(1000.0),
                    accuracy_m: Some(10.0),
                    speed_mps: None,
                    bearing_deg: None,
                },
                GpsPoint {
                    latitude: 37.7755,
                    longitude: -122.4185,
                    timestamp: Some(1005.0),
                    accuracy_m: Some(8.0),
                    speed_mps: None,
                    bearing_deg: None,
                },
                GpsPoint {
                    latitude: 37.7762,
                    longitude: -122.4170,
                    timestamp: Some(1010.0),
                    accuracy_m: Some(12.0),
                    speed_mps: None,
                    bearing_deg: None,
                },
            ],
            search_radius_m: 200.0,
        };
        let result = match_trace(&req, &network);
        assert_eq!(result.matched_points.len(), 3);
        assert!(result.confidence > 0.0);
        assert!(result.total_distance_m > 0.0);
    }

    #[test]
    fn test_empty_trace() {
        let network = RoadNetwork::demo();
        let req = MapMatchRequest {
            trace: vec![],
            search_radius_m: 50.0,
        };
        let result = match_trace(&req, &network);
        assert!(result.matched_points.is_empty());
        assert_eq!(result.confidence, 0.0);
    }

    fn two_parallel_roads(latitudes: [(&str, f64); 2]) -> RoadNetwork {
        RoadNetwork::new(
            latitudes
                .into_iter()
                .map(|(name, latitude)| RoadSegment {
                    id: Uuid::new_v4(),
                    name: name.to_string(),
                    road_class: "residential".to_string(),
                    geometry: vec![[2.00, latitude], [2.01, latitude]],
                    average_speed_kmh: 30.0,
                    oneway: false,
                })
                .collect(),
        )
    }

    fn trace_of(points: &[(f64, f64)]) -> Vec<GpsPoint> {
        points
            .iter()
            .map(|&(latitude, longitude)| GpsPoint {
                latitude,
                longitude,
                timestamp: None,
                accuracy_m: None,
                speed_mps: None,
                bearing_deg: None,
            })
            .collect()
    }

    fn matched_road_names(network: &RoadNetwork, trace: &[(f64, f64)]) -> Vec<Option<String>> {
        let request = MapMatchRequest {
            trace: trace_of(trace),
            search_radius_m: 50.0,
        };
        match_trace(&request, network)
            .matched_points
            .into_iter()
            .map(|point| point.road_name)
            .collect()
    }

    #[test]
    fn a_point_with_no_road_nearby_leaves_the_rest_of_the_trace_on_the_nearest_road() {
        // 0.00036 degrees of latitude is 40 m
        let network = two_parallel_roads([("Far", 48.00036), ("Near", 48.0)]);
        let off_road = (48.01, 2.003);
        let near = Some("Near".to_string());

        assert_eq!(
            matched_road_names(
                &network,
                &[
                    (48.0, 2.001),
                    (48.0, 2.002),
                    off_road,
                    (48.0, 2.004),
                    (48.0, 2.005),
                ],
            ),
            [near.clone(), near.clone(), None, near.clone(), near.clone()]
        );
        assert_eq!(
            matched_road_names(&network, &[off_road, (48.0, 2.004), (48.0, 2.005)]),
            [None, near.clone(), near]
        );
    }

    #[test]
    fn a_point_with_no_road_nearby_adds_nothing_to_the_distance() {
        let network = two_parallel_roads([("Far", 48.1), ("Near", 48.0)]);
        let request = MapMatchRequest {
            trace: trace_of(&[(48.0, 2.001), (48.02, 2.003), (48.0, 2.005)]),
            search_radius_m: 50.0,
        };

        let result = match_trace(&request, &network);

        let expected_m = Coord::new(48.0, 2.001).distance_to(Coord::new(48.0, 2.005));
        assert!((result.total_distance_m - expected_m).abs() < 1e-6);
        assert_eq!(result.road_segments.len(), 1);
        assert!((result.road_segments[0].distance_m - expected_m).abs() < 1e-6);
        assert_eq!(result.matched_route, [[2.001, 48.0], [2.005, 48.0]]);
        assert_eq!(result.matched_points[1].road_name, None);
    }

    #[test]
    fn a_trace_stays_on_its_road_when_one_point_is_slightly_closer_to_the_next_road() {
        // the roads are 5 m apart, and the middle point is 3 m from one and 2 m from the other
        let network = two_parallel_roads([("Driven", 48.0), ("Parallel", 48.000045)]);
        let driven = Some("Driven".to_string());

        assert_eq!(
            matched_road_names(
                &network,
                &[(48.0, 2.002), (48.000027, 2.004), (48.0, 2.006)]
            ),
            [driven.clone(), driven.clone(), driven]
        );
    }

    #[test]
    fn test_different_traces() {
        let network = RoadNetwork::demo();
        let req_market = MapMatchRequest {
            trace: vec![
                GpsPoint {
                    latitude: 37.7740,
                    longitude: -122.4200,
                    timestamp: Some(0.0),
                    accuracy_m: None,
                    speed_mps: None,
                    bearing_deg: None,
                },
                GpsPoint {
                    latitude: 37.7770,
                    longitude: -122.4150,
                    timestamp: Some(5.0),
                    accuracy_m: None,
                    speed_mps: None,
                    bearing_deg: None,
                },
            ],
            search_radius_m: 200.0,
        };
        let req_mission = MapMatchRequest {
            trace: vec![
                GpsPoint {
                    latitude: 37.7720,
                    longitude: -122.4200,
                    timestamp: Some(0.0),
                    accuracy_m: None,
                    speed_mps: None,
                    bearing_deg: None,
                },
                GpsPoint {
                    latitude: 37.7750,
                    longitude: -122.4150,
                    timestamp: Some(5.0),
                    accuracy_m: None,
                    speed_mps: None,
                    bearing_deg: None,
                },
            ],
            search_radius_m: 200.0,
        };

        let result_market = match_trace(&req_market, &network);
        let result_mission = match_trace(&req_mission, &network);

        let market_road = result_market.matched_points[0].road_name.as_deref();
        let mission_road = result_mission.matched_points[0].road_name.as_deref();
        assert_ne!(market_road, mission_road);
    }
}
