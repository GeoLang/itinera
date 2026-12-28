const LONGEST_MOVED_STRETCH: usize = 3;
const SMALLEST_GAIN_S: f64 = 1e-6;
const MAX_FIRST_STOPS: usize = 12;

#[derive(Debug, Clone, PartialEq)]
pub struct OrderedTrip {
    pub order: Vec<usize>,
    pub duration_s: f64,
}

#[must_use]
pub fn fastest_stop_order(seconds: &[Vec<f64>], return_to_depot: bool) -> OrderedTrip {
    let duration_of = |order: &[usize]| -> f64 {
        let mut previous = 0;
        let mut total = 0.0;
        for &stop in order {
            total += seconds[previous][stop];
            previous = stop;
        }
        if return_to_depot {
            total += seconds[previous][0];
        }
        total
    };

    let improved = |mut order: Vec<usize>| {
        let mut duration_s = duration_of(&order);
        loop {
            let faster = changed_orders(&order)
                .map(|changed| {
                    let changed_s = duration_of(&changed);
                    (changed, changed_s)
                })
                .find(|(_, changed_s)| *changed_s < duration_s - SMALLEST_GAIN_S);
            let Some(faster) = faster else {
                return OrderedTrip { order, duration_s };
            };
            (order, duration_s) = faster;
        }
    };

    // each first stop can end in another order that no single change makes faster
    let mut first_stops: Vec<usize> = (1..seconds.len()).collect();
    first_stops.sort_by(|&left, &right| seconds[0][left].total_cmp(&seconds[0][right]));
    first_stops
        .into_iter()
        .take(MAX_FIRST_STOPS)
        .map(|first| improved(nearest_next(seconds, first)))
        .min_by(|left, right| left.duration_s.total_cmp(&right.duration_s))
        .unwrap_or(OrderedTrip {
            order: Vec::new(),
            duration_s: 0.0,
        })
}

fn nearest_next(seconds: &[Vec<f64>], first: usize) -> Vec<usize> {
    let mut left: Vec<usize> = (1..seconds.len()).filter(|&stop| stop != first).collect();
    let mut order = vec![first];
    let mut current = first;
    while let Some(place) = (0..left.len())
        .min_by(|&a, &b| seconds[current][left[a]].total_cmp(&seconds[current][left[b]]))
    {
        current = left.swap_remove(place);
        order.push(current);
    }
    order
}

fn changed_orders(order: &[usize]) -> impl Iterator<Item = Vec<usize>> {
    let count = order.len();
    let turned = (0..count).flat_map(move |start| {
        (start + 2..=count).map(move |end| {
            let mut changed = order.to_vec();
            changed[start..end].reverse();
            changed
        })
    });
    let moved = (1..=LONGEST_MOVED_STRETCH.min(count)).flat_map(move |length| {
        (0..=count - length).flat_map(move |start| {
            (0..=count - length)
                .filter(move |&place| place != start)
                .map(move |place| {
                    let mut changed = order.to_vec();
                    let stretch: Vec<usize> = changed.drain(start..start + length).collect();
                    changed.splice(place..place, stretch);
                    changed
                })
        })
    });
    turned.chain(moved)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_stops_take_no_time() {
        assert_eq!(
            fastest_stop_order(&[vec![0.0]], true),
            OrderedTrip {
                order: vec![],
                duration_s: 0.0
            }
        );
    }

    #[test]
    fn a_one_way_ring_is_driven_in_its_direction() {
        // 10 s to the next stop of the ring, so 40 s to the one behind
        let seconds: Vec<Vec<f64>> = (0..5)
            .map(|from| {
                (0..5)
                    .map(|to| f64::from((to - from + 5) % 5) * 10.0)
                    .collect()
            })
            .collect();

        let trip = fastest_stop_order(&seconds, true);

        assert_eq!(trip.order, [1, 2, 3, 4]);
        assert_eq!(trip.duration_s, 50.0);
    }

    fn uneven_times(stop_count: usize, seed: u64) -> Vec<Vec<f64>> {
        let mut state = seed;
        let mut next = || {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            (state >> 33) as f64 / (1u64 << 31) as f64
        };
        let places: Vec<(f64, f64)> = (0..=stop_count).map(|_| (next(), next())).collect();
        places
            .iter()
            .map(|from| {
                places
                    .iter()
                    .map(|to| (from.0 - to.0).hypot(from.1 - to.1) * 1000.0 * (1.0 + 0.3 * next()))
                    .collect()
            })
            .collect()
    }

    fn exact_duration_s(seconds: &[Vec<f64>], return_to_depot: bool) -> f64 {
        fn visit(seconds: &[Vec<f64>], back: bool, current: usize, left: &mut Vec<usize>) -> f64 {
            if left.is_empty() {
                return if back { seconds[current][0] } else { 0.0 };
            }
            (0..left.len())
                .map(|place| {
                    let stop = left.remove(place);
                    let total = seconds[current][stop] + visit(seconds, back, stop, left);
                    left.insert(place, stop);
                    total
                })
                .fold(f64::INFINITY, f64::min)
        }
        visit(
            seconds,
            return_to_depot,
            0,
            &mut (1..seconds.len()).collect(),
        )
    }

    #[test]
    fn seven_stops_are_within_1_percent_of_the_best_order_when_directions_differ() {
        for seed in 0..40 {
            for return_to_depot in [true, false] {
                let seconds = uneven_times(7, seed);
                let trip = fastest_stop_order(&seconds, return_to_depot);
                let mut visited = vec![0];
                visited.extend(&trip.order);
                if return_to_depot {
                    visited.push(0);
                }
                let driven_s: f64 = visited.windows(2).map(|leg| seconds[leg[0]][leg[1]]).sum();
                assert!((trip.duration_s - driven_s).abs() < 1e-6, "seed {seed}");
                let best_s = exact_duration_s(&seconds, return_to_depot);
                assert!(
                    trip.duration_s < best_s * 1.01,
                    "seed {seed}: {} s and {best_s} s",
                    trip.duration_s
                );
            }
        }
    }
}
