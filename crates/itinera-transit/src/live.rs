use std::collections::HashMap;
use std::ops::{Range, RangeInclusive};
use std::sync::Arc;
use std::time::SystemTime;

use jiff::civil::Date;
use jiff::{Timestamp, ToSpan};

use crate::day_timetable::{SECONDS_PER_DAY, service_start};
use crate::feed_table::seconds_of;
use crate::gtfs_realtime::{
    Alert, EntitySelector, FeedMessage, StopScheduleRelationship, StopTimeEvent, StopTimeUpdate,
    TranslatedString, Translation, TripDescriptor, TripScheduleRelationship, TripUpdate,
};
use crate::journey::{Journey, Leg};
use crate::timetable::{FeedIds, Route, StopTime, Timetable, Trip};

const LONGEST_AGE_S: i64 = 300;

pub struct LiveMessage {
    pub source: String,
    pub zip: Option<String>,
    pub message: FeedMessage,
    pub read_at: SystemTime,
}

#[derive(Debug)]
pub struct ServiceAlert {
    pub header: Vec<Translation>,
    pub description: Vec<Translation>,
    pub url: Vec<Translation>,
}

#[derive(Default)]
pub(crate) struct LiveTimes {
    pub trips: HashMap<(u32, Date), LiveTrip>,
    alerts: Vec<AlertInTimetable>,
}

pub(crate) enum LiveTrip {
    Cancelled,
    Running {
        // like in the timetable, seconds from the start of the service day
        stop_times: Vec<StopTime>,
        skipped_stops: Vec<usize>,
    },
}

struct AlertInTimetable {
    alert: Arc<ServiceAlert>,
    active_s: Vec<RangeInclusive<i64>>,
    scope: AlertScope,
}

enum AlertScope {
    Rides(Vec<SelectorInTimetable>),
    AgencyWide(Vec<Arc<Route>>),
}

struct SelectorInTimetable {
    route: Option<u32>,
    trips: Option<Range<u32>>,
    stops: Option<Vec<u32>>,
}

pub(crate) struct RiddenPart {
    pub route: u32,
    pub trip: u32,
    pub board: u32,
    pub alight: u32,
    pub departure: Timestamp,
    pub arrival: Timestamp,
}

impl LiveTimes {
    pub fn is_empty(&self) -> bool {
        self.trips.is_empty() && self.alerts.is_empty()
    }

    pub fn add(
        &mut self,
        timetable: &Timetable,
        live: &LiveMessage,
        now: Timestamp,
    ) -> Result<(), String> {
        let read_at = unix_seconds(live.read_at);
        if now.as_second() - read_at > LONGEST_AGE_S {
            return Ok(());
        }
        let feed = feed_index(timetable, live.zip.as_deref())?;
        let ids = &timetable.ids[feed];
        let header_time = live.message.header.timestamp;
        let is_fresh = |timestamp: Option<u64>| {
            timestamp
                .is_none_or(|time| now.as_second().saturating_sub_unsigned(time) <= LONGEST_AGE_S)
        };

        let mut trip_ids = 0;
        let mut trip_ids_in_the_timetable = 0;
        for entity in &live.message.entity {
            if let Some(alert) = &entity.alert {
                self.alerts.extend(alert_in(timetable, ids, alert));
            }
            let Some(update) = &entity.trip_update else {
                continue;
            };
            let Some(trip_id) = &update.trip.trip_id else {
                continue;
            };
            trip_ids += 1;
            let Some(trips) = ids.trips.get(trip_id) else {
                continue;
            };
            trip_ids_in_the_timetable += 1;
            let Some(run) = TripRun::find(timetable, trips, &update.trip, now) else {
                continue;
            };
            let relationship = update.trip.schedule_relationship.unwrap_or_default();
            let live_trip = match TripScheduleRelationship::try_from(relationship) {
                Ok(TripScheduleRelationship::Canceled | TripScheduleRelationship::Deleted) => {
                    is_fresh(header_time).then_some(LiveTrip::Cancelled)
                }
                Ok(TripScheduleRelationship::Scheduled | TripScheduleRelationship::Unscheduled) => {
                    is_fresh(update.timestamp.or(header_time))
                        .then(|| run.with_update(timetable, ids, update))
                        .flatten()
                }
                _ => None,
            };
            self.trips
                .extend(live_trip.map(|live_trip| ((run.trip, run.service_date), live_trip)));
        }
        if trip_ids > 0 && trip_ids_in_the_timetable == 0 {
            return Err(format!(
                "none of its {trip_ids} trips is in {}",
                timetable.feeds[feed].file
            ));
        }
        Ok(())
    }

    pub fn alerts_for(&self, ride: &RiddenPart) -> Vec<Arc<ServiceAlert>> {
        self.alerts
            .iter()
            .filter(|alert| match &alert.scope {
                AlertScope::Rides(selectors) => {
                    alert.is_active_between(ride.departure, ride.arrival)
                        && selectors.iter().any(|selector| selector.is_for(ride))
                }
                AlertScope::AgencyWide(_) => false,
            })
            .map(|alert| alert.alert.clone())
            .collect()
    }

    pub fn agency_alerts_for(&self, journeys: &[Journey]) -> Vec<Arc<ServiceAlert>> {
        self.agency_alerts(|alert, routes| {
            journeys.iter().any(|journey| {
                let uses_a_route = journey.legs.iter().any(|leg| match leg {
                    Leg::Ride(ride) => routes.iter().any(|route| Arc::ptr_eq(route, &ride.route)),
                    Leg::Walk(_) => false,
                });
                uses_a_route
                    && alert.is_active_between(
                        journey.departure.timestamp(),
                        journey.arrival.timestamp(),
                    )
            })
        })
    }

    pub fn agency_alerts_between(
        &self,
        start: Timestamp,
        end: Timestamp,
    ) -> Vec<Arc<ServiceAlert>> {
        self.agency_alerts(|alert, _| alert.is_active_between(start, end))
    }

    fn agency_alerts(
        &self,
        applies: impl Fn(&AlertInTimetable, &[Arc<Route>]) -> bool,
    ) -> Vec<Arc<ServiceAlert>> {
        self.alerts
            .iter()
            .filter(|alert| match &alert.scope {
                AlertScope::AgencyWide(routes) => applies(alert, routes),
                AlertScope::Rides(_) => false,
            })
            .map(|alert| alert.alert.clone())
            .collect()
    }
}

impl AlertInTimetable {
    fn is_active_between(&self, start: Timestamp, end: Timestamp) -> bool {
        self.active_s
            .iter()
            .any(|active| *active.start() <= end.as_second() && start.as_second() <= *active.end())
    }
}

impl SelectorInTimetable {
    fn is_for(&self, ride: &RiddenPart) -> bool {
        self.route.is_none_or(|route| route == ride.route)
            && self
                .trips
                .as_ref()
                .is_none_or(|trips| trips.contains(&ride.trip))
            && self
                .stops
                .as_ref()
                .is_none_or(|stops| stops.contains(&ride.board) || stops.contains(&ride.alight))
    }
}

pub(crate) fn unix_seconds(time: SystemTime) -> i64 {
    Timestamp::try_from(time)
        .expect("the clock is inside the years of jiff")
        .as_second()
}

fn feed_index(timetable: &Timetable, zip: Option<&str>) -> Result<usize, String> {
    match zip {
        Some(zip) => timetable
            .feeds
            .iter()
            .position(|feed| feed.file == zip)
            .ok_or_else(|| format!("{zip} is not loaded")),
        None if timetable.feeds.len() == 1 => Ok(0),
        None => Err(format!(
            "{} GTFS zips are loaded, put the name of one before the url, like {}=https://...",
            timetable.feeds.len(),
            timetable.feeds[0].file
        )),
    }
}

fn alert_in(timetable: &Timetable, ids: &FeedIds, alert: &Alert) -> Option<AlertInTimetable> {
    let scope = alert_scope(timetable, ids, &alert.informed_entity)?;
    let seconds = |time: u64| i64::try_from(time).unwrap_or(i64::MAX);
    let mut active_s: Vec<RangeInclusive<i64>> = alert
        .active_period
        .iter()
        .map(|period| period.start.map_or(i64::MIN, seconds)..=period.end.map_or(i64::MAX, seconds))
        .collect();
    if active_s.is_empty() {
        active_s.push(i64::MIN..=i64::MAX);
    }
    let translations = |text: &Option<TranslatedString>| {
        text.as_ref()
            .map(|text| text.translation.clone())
            .unwrap_or_default()
    };
    Some(AlertInTimetable {
        alert: Arc::new(ServiceAlert {
            header: translations(&alert.header_text),
            description: translations(&alert.description_text),
            url: translations(&alert.url),
        }),
        active_s,
        scope,
    })
}

fn alert_scope(
    timetable: &Timetable,
    ids: &FeedIds,
    selectors: &[EntitySelector],
) -> Option<AlertScope> {
    if selectors.iter().any(names_a_route_trip_or_stop) {
        let selectors: Vec<SelectorInTimetable> = selectors
            .iter()
            .filter(|selector| names_a_route_trip_or_stop(selector))
            .filter_map(|selector| selector_in(ids, selector))
            .collect();
        return (!selectors.is_empty()).then_some(AlertScope::Rides(selectors));
    }
    let routes: Vec<Arc<Route>> = ids
        .routes
        .values()
        .map(|&route| &timetable.routes[route as usize])
        .filter(|route| {
            selectors
                .iter()
                .any(|selector| is_for_agency_or_type_of(selector, route))
        })
        .cloned()
        .collect();
    (!routes.is_empty()).then_some(AlertScope::AgencyWide(routes))
}

fn names_a_route_trip_or_stop(selector: &EntitySelector) -> bool {
    let trip = selector.trip.as_ref();
    selector.route_id.is_some()
        || selector.stop_id.is_some()
        || trip.is_some_and(|trip| trip.trip_id.is_some() || trip.route_id.is_some())
}

fn is_for_agency_or_type_of(selector: &EntitySelector, route: &Route) -> bool {
    if selector.agency_id.is_none() && selector.route_type.is_none() {
        return false;
    }
    // gtfs agency_id can be empty in a feed with one agency
    let is_for_agency = selector.agency_id.is_none()
        || route.agency_id.is_none()
        || selector.agency_id == route.agency_id;
    let is_for_type = selector
        .route_type
        .is_none_or(|route_type| route_type == i32::from(route.route_type));
    is_for_agency && is_for_type
}

fn selector_in(ids: &FeedIds, selector: &EntitySelector) -> Option<SelectorInTimetable> {
    let trip = selector.trip.as_ref();
    let route_id = selector
        .route_id
        .as_ref()
        .or_else(|| trip.and_then(|trip| trip.route_id.as_ref()));
    let trip_id = trip.and_then(|trip| trip.trip_id.as_ref());
    let stop_id = selector.stop_id.as_ref();
    let route = route_id.map(|id| ids.routes.get(id).copied());
    let trips = trip_id.map(|id| ids.trips.get(id).cloned());
    let stops = stop_id.map(|id| ids.stops.get(id).cloned());
    if matches!(route, Some(None)) || matches!(trips, Some(None)) || matches!(stops, Some(None)) {
        return None;
    }
    Some(SelectorInTimetable {
        route: route.flatten(),
        trips: trips.flatten(),
        stops: stops.flatten(),
    })
}

struct TripRun {
    trip: u32,
    service_date: Date,
}

impl TripRun {
    fn find(
        timetable: &Timetable,
        trips: &Range<u32>,
        descriptor: &TripDescriptor,
        now: Timestamp,
    ) -> Option<Self> {
        let trip_index = if trips.len() == 1 {
            trips.start
        } else {
            // a trip with frequencies has several departures, and its start_time says which one
            let start_s = seconds_of(descriptor.start_time.as_ref()?)?.cast_signed();
            trips.clone().find(|&trip| {
                let trip = &timetable.trips[trip as usize];
                timetable.trip_stop_times(trip)[0].departure_s + trip.shift_s == start_s
            })?
        };
        let trip = &timetable.trips[trip_index as usize];
        let service = &timetable.services[trip.service as usize];
        let service_date = match &descriptor.start_date {
            Some(date) => Date::strptime("%Y%m%d", date)
                .ok()
                .filter(|&date| service.runs_on(date))?,
            None => {
                let today = now.to_zoned_datetime(timetable.time_zone.clone()).date();
                (-timetable.days_still_running()..=1)
                    .map(|days| today.saturating_add(days.days()))
                    .filter(|&date| service.runs_on(date))
                    .min_by_key(|&date| seconds_away(timetable, trip, date, now))?
            }
        };
        Some(Self {
            trip: trip_index,
            service_date,
        })
    }

    fn with_update(
        &self,
        timetable: &Timetable,
        ids: &FeedIds,
        update: &TripUpdate,
    ) -> Option<LiveTrip> {
        let trip = &timetable.trips[self.trip as usize];
        let updates = updates_by_position(timetable, ids, trip, &update.stop_time_update)?;
        let start_s = service_start(&timetable.time_zone, self.service_date).as_second();
        let delay_at = |event: &Option<StopTimeEvent>, scheduled_s: i64| {
            event.as_ref().and_then(|event| {
                event
                    .time
                    .map(|time| time.saturating_sub(start_s + scheduled_s))
                    .or(event.delay.map(i64::from))
            })
        };

        let mut delay_s = update.delay.map(i64::from);
        let mut has_information = delay_s.is_some();
        let mut skipped_stops = Vec::new();
        let mut stop_times: Vec<StopTime> = Vec::with_capacity(updates.len());
        for (position, (scheduled, update)) in timetable
            .trip_stop_times(trip)
            .iter()
            .zip(&updates)
            .enumerate()
        {
            let scheduled_arrival_s = i64::from(scheduled.arrival_s + trip.shift_s);
            let scheduled_departure_s = i64::from(scheduled.departure_s + trip.shift_s);
            let mut arrival_delay_s = delay_s;
            if let Some(update) = update {
                let relationship = update.schedule_relationship.unwrap_or_default();
                match StopScheduleRelationship::try_from(relationship) {
                    Ok(StopScheduleRelationship::Skipped) => {
                        skipped_stops.push(position);
                        has_information = true;
                    }
                    Ok(StopScheduleRelationship::NoData) => {
                        arrival_delay_s = None;
                        delay_s = None;
                    }
                    Ok(
                        StopScheduleRelationship::Scheduled | StopScheduleRelationship::Unscheduled,
                    ) => {
                        arrival_delay_s =
                            delay_at(&update.arrival, scheduled_arrival_s).or(delay_s);
                        delay_s =
                            delay_at(&update.departure, scheduled_departure_s).or(arrival_delay_s);
                        has_information |= delay_s.is_some();
                    }
                    Err(_) => return None,
                }
            }
            let departure_s = scheduled_departure_s + checked_delay(delay_s)?;
            let arrival_s =
                (scheduled_arrival_s + checked_delay(arrival_delay_s)?).min(departure_s);
            stop_times.push(StopTime {
                arrival_s: i32::try_from(arrival_s).ok()?,
                departure_s: i32::try_from(departure_s).ok()?,
            });
        }
        if !has_information {
            return None;
        }

        let first_update = updates.iter().position(Option::is_some).unwrap_or(0);
        for position in (0..first_update).rev() {
            // the stops behind an early vehicle have no update and are scheduled after the next one
            let latest_s = stop_times[position + 1].arrival_s;
            let passed = &mut stop_times[position];
            passed.arrival_s = passed.arrival_s.min(latest_s);
            passed.departure_s = passed.departure_s.min(latest_s);
        }
        for position in 1..stop_times.len() {
            // after no data the schedule starts again, before the times of a late vehicle
            let earliest_s = stop_times[position - 1].departure_s;
            let next = &mut stop_times[position];
            next.arrival_s = next.arrival_s.max(earliest_s);
            next.departure_s = next.departure_s.max(earliest_s);
        }
        Some(LiveTrip::Running {
            stop_times,
            skipped_stops,
        })
    }
}

fn checked_delay(delay_s: Option<i64>) -> Option<i64> {
    let delay_s = delay_s.unwrap_or(0);
    (delay_s.unsigned_abs() < u64::from(SECONDS_PER_DAY.unsigned_abs())).then_some(delay_s)
}

fn seconds_away(timetable: &Timetable, trip: &Trip, date: Date, now: Timestamp) -> i64 {
    let stop_times = timetable.trip_stop_times(trip);
    let shift_s = service_start(&timetable.time_zone, date).as_second() + i64::from(trip.shift_s);
    let first_departure_s = shift_s + i64::from(stop_times[0].departure_s);
    let last_arrival_s = shift_s + i64::from(stop_times[stop_times.len() - 1].arrival_s);
    (first_departure_s - now.as_second())
        .max(now.as_second() - last_arrival_s)
        .max(0)
}

fn updates_by_position<'message>(
    timetable: &Timetable,
    ids: &FeedIds,
    trip: &Trip,
    updates: &'message [StopTimeUpdate],
) -> Option<Vec<Option<&'message StopTimeUpdate>>> {
    let stops = &timetable.patterns[trip.pattern as usize].stops;
    let sequences = &timetable.stop_sequences[trip.stop_sequences as usize];
    let mut by_position = vec![None; stops.len()];
    let mut next_position = 0;
    for update in updates {
        let is_at = |position: &usize| {
            update.stop_id.as_ref().is_none_or(|id| {
                ids.stops
                    .get(id)
                    .is_some_and(|with_id| with_id.contains(&stops[*position].stop))
            })
        };
        let position = match update.stop_sequence {
            Some(sequence) => sequences.binary_search(&sequence).ok().filter(is_at)?,
            None => {
                update.stop_id.as_ref()?;
                (next_position..stops.len()).find(is_at)?
            }
        };
        if position < next_position {
            return None;
        }
        by_position[position] = Some(update);
        next_position = position + 1;
    }
    Some(by_position)
}
