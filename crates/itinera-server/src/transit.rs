use std::sync::Arc;

use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Json, Response};
use itinera_graph::Coord;
use itinera_transit::gtfs_realtime::Translation;
use itinera_transit::{
    DEFAULT_MAX_WALK_S, Feed, Journey, LeftOutForWheelchair, Leg, NamedPlace, RideLeg,
    ServiceAlert, TransitError, TransitIsochroneRequest, TransitNetwork, Traveller, TripRequest,
    TripTime, WalkLeg, local_time_with_offset, parse_local_time,
};
use serde::{Deserialize, Serialize};

use crate::handlers::{
    ErrorResponse, StepResponse, bad_request, checked_coord, parse_coord, run_with_permit,
};
use crate::state::AppState;

type Failure = (StatusCode, Json<ErrorResponse>);

#[derive(Debug, Deserialize)]
pub(crate) struct PlanQuery {
    from: String,
    to: String,
    departure: Option<String>,
    window_minutes: Option<u32>,
    arrival: Option<String>,
    max_walk_s: Option<u32>,
    #[serde(default)]
    wheelchair: bool,
}

impl PlanQuery {
    fn time(&self) -> Result<TripTime, String> {
        match (&self.departure, self.window_minutes, &self.arrival) {
            (Some(departure), None, None) => Ok(TripTime::DepartAt(parse_local_time(departure)?)),
            (Some(departure), Some(minutes), None) => Ok(TripTime::DepartWithin {
                from: parse_local_time(departure)?,
                minutes,
            }),
            (None, None, Some(arrival)) => Ok(TripTime::ArriveBy(parse_local_time(arrival)?)),
            (None, Some(_), Some(_)) => {
                Err("window_minutes needs departure, not arrival".to_string())
            }
            (None, _, None) => Err("departure or arrival is missing".to_string()),
            (Some(_), _, Some(_)) => Err("give departure or arrival, not both".to_string()),
        }
    }
}

#[derive(Debug, Deserialize)]
pub(crate) struct TransitIsochroneQuery {
    lat: f64,
    lon: f64,
    departure: String,
    max_seconds: u32,
    max_walk_s: Option<u32>,
    #[serde(default)]
    wheelchair: bool,
}

#[derive(Debug, Serialize)]
pub(crate) struct TransitIsochroneResponse {
    reachable_stops: usize,
    reachable_nodes: usize,
    areas: Vec<Vec<Vec<[f64; 2]>>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    left_out_for_wheelchair: Option<LeftOutResponse>,
}

#[derive(Debug, Default, Serialize)]
pub(crate) struct FeedsResponse {
    timezone: Option<String>,
    load_error: Option<String>,
    feeds: Vec<FeedResponse>,
}

#[derive(Debug, Serialize)]
struct FeedResponse {
    file: String,
    publisher: Option<String>,
    version: Option<String>,
    agencies: Vec<String>,
    service_start: String,
    service_end: String,
    stops: usize,
    routes: usize,
    trips: usize,
    skipped_rows: SkippedRows,
    stops_outside_road_network: usize,
    left_out_for_wheelchair: LeftOutResponse,
}

#[derive(Debug, Serialize)]
struct LeftOutResponse {
    trips_without_information: usize,
    stops_without_information: usize,
    entrances_without_information: usize,
    accessible_stops_without_step_free_way: usize,
}

#[derive(Debug, Serialize)]
struct SkippedRows {
    trip_under_two_stops: usize,
    pickup_window: usize,
    route_or_trip_transfer: usize,
}

#[derive(Debug, Serialize)]
pub(crate) struct PlanResponse {
    alerts: Vec<AlertResponse>,
    journeys: Vec<JourneyResponse>,
    #[serde(skip_serializing_if = "Option::is_none")]
    left_out_for_wheelchair: Option<LeftOutResponse>,
}

#[derive(Debug, Serialize)]
struct NoJourneyResponse {
    error: String,
    alerts: Vec<AlertResponse>,
}

#[derive(Debug, Serialize)]
struct JourneyResponse {
    departure: String,
    arrival: String,
    duration_s: i64,
    rides: usize,
    walk_s: i64,
    legs: Vec<LegResponse>,
}

#[derive(Debug, Serialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
enum LegResponse {
    Walk {
        departure: String,
        arrival: String,
        distance_m: f64,
        from: PlaceResponse,
        to: PlaceResponse,
        geometry: Vec<[f64; 2]>,
        steps: Vec<StepResponse>,
    },
    Ride {
        departure: String,
        arrival: String,
        route: RouteResponse,
        headsign: Option<String>,
        headway_s: Option<u32>,
        live: bool,
        alerts: Vec<AlertResponse>,
        from: BoardingResponse,
        to: AlightingResponse,
        stops_between: Vec<PassedStopResponse>,
        geometry: Vec<[f64; 2]>,
    },
}

#[derive(Debug, Serialize)]
struct AlertResponse {
    header: Vec<TranslationResponse>,
    description: Vec<TranslationResponse>,
    url: Vec<TranslationResponse>,
}

#[derive(Debug, Serialize)]
struct TranslationResponse {
    language: Option<String>,
    text: String,
}

#[derive(Debug, Serialize)]
struct PlaceResponse {
    name: Option<String>,
    lat: f64,
    lon: f64,
}

#[derive(Debug, Serialize)]
struct BoardingResponse {
    #[serde(flatten)]
    place: PlaceResponse,
    pickup_type: u8,
}

#[derive(Debug, Serialize)]
struct AlightingResponse {
    #[serde(flatten)]
    place: PlaceResponse,
    drop_off_type: u8,
}

#[derive(Debug, Serialize)]
struct PassedStopResponse {
    #[serde(flatten)]
    place: PlaceResponse,
    arrival: String,
}

#[derive(Debug, Serialize)]
struct RouteResponse {
    short_name: Option<String>,
    long_name: Option<String>,
    #[serde(rename = "type")]
    route_type: u16,
    color: Option<String>,
    agency: String,
}

pub(crate) async fn transit_feeds(
    State(state): State<AppState>,
) -> Result<Json<FeedsResponse>, Failure> {
    let Some(transit) = &state.transit else {
        return Ok(Json(FeedsResponse::default()));
    };
    let transit = transit.read().expect("no code panics with this lock");
    if transit.network.is_none() && transit.load_error.is_none() {
        return Err(still_loading());
    }
    let network = transit.network.as_deref();
    Ok(Json(FeedsResponse {
        timezone: network.map(|network| network.time_zone_name().to_string()),
        load_error: transit.load_error.clone(),
        feeds: network
            .into_iter()
            .flat_map(TransitNetwork::feeds)
            .map(FeedResponse::from)
            .collect(),
    }))
}

pub(crate) async fn transit_plan(
    State(state): State<AppState>,
    Query(params): Query<PlanQuery>,
) -> Result<Response, Failure> {
    ::metrics::counter!("itinera_transit_plan_requests").increment(1);
    let network = loaded_network(&state)?;
    let request = TripRequest {
        from: parse_coord(&params.from).map_err(bad_request)?,
        to: parse_coord(&params.to).map_err(bad_request)?,
        time: params.time().map_err(bad_request)?,
        max_walk_s: params.max_walk_s.unwrap_or(DEFAULT_MAX_WALK_S),
        traveller: traveller(params.wheelchair),
    };
    let left_out_for_wheelchair = left_out(&network, request.traveller);
    let time = request.time;

    let graph = state.graph.clone();
    let planning_network = network.clone();
    let planned = run_with_permit(&state.routing_permits, move || {
        planning_network.plan(&graph, &request).map_err(refusal)
    })
    .await;

    let agency_alerts = |journeys: &[Journey]| -> Vec<AlertResponse> {
        let alerts = network.agency_alerts(time, journeys);
        alerts.iter().map(|alert| (&**alert).into()).collect()
    };
    match planned {
        Ok(journeys) => Ok(Json(PlanResponse {
            alerts: agency_alerts(&journeys),
            journeys: journeys.iter().map(JourneyResponse::from).collect(),
            left_out_for_wheelchair,
        })
        .into_response()),
        Err((StatusCode::NOT_FOUND, Json(ErrorResponse { error }))) => {
            let alerts = agency_alerts(&[]);
            let body = Json(NoJourneyResponse { error, alerts });
            Ok((StatusCode::NOT_FOUND, body).into_response())
        }
        Err(failure) => Err(failure),
    }
}

pub(crate) async fn transit_isochrone(
    State(state): State<AppState>,
    Query(params): Query<TransitIsochroneQuery>,
) -> Result<Json<TransitIsochroneResponse>, Failure> {
    ::metrics::counter!("itinera_transit_isochrone_requests").increment(1);
    let network = loaded_network(&state)?;
    let request = TransitIsochroneRequest {
        from: checked_coord("origin", params.lat, params.lon).map_err(bad_request)?,
        departure: parse_local_time(&params.departure).map_err(bad_request)?,
        max_seconds: params.max_seconds,
        max_walk_s: params.max_walk_s.unwrap_or(DEFAULT_MAX_WALK_S),
        traveller: traveller(params.wheelchair),
    };
    let left_out_for_wheelchair = left_out(&network, request.traveller);

    let graph = state.graph.clone();
    let isochrone = run_with_permit(&state.routing_permits, move || {
        network.isochrone(&graph, &request).map_err(refusal)
    })
    .await?;

    Ok(Json(TransitIsochroneResponse {
        reachable_stops: isochrone.stops_reached_by_vehicle,
        reachable_nodes: isochrone.on_foot.node_count,
        areas: isochrone
            .on_foot
            .polygons
            .iter()
            .map(|rings| rings.iter().map(|ring| positions(ring)).collect())
            .collect(),
        left_out_for_wheelchair,
    }))
}

fn traveller(wheelchair: bool) -> Traveller {
    if wheelchair {
        Traveller::InWheelchair
    } else {
        Traveller::OnFoot
    }
}

fn left_out(network: &TransitNetwork, traveller: Traveller) -> Option<LeftOutResponse> {
    (traveller == Traveller::InWheelchair).then(|| network.left_out_for_wheelchair().into())
}

fn refusal(error: TransitError) -> Failure {
    let status = match error {
        TransitError::NoJourney
        | TransitError::NoJourneyInWindow { .. }
        | TransitError::NoJourneyBeforeArrival
        | TransitError::NoWheelchairJourney { .. } => StatusCode::NOT_FOUND,
        TransitError::OutsideRoadNetwork(_)
        | TransitError::WalkTooLong { .. }
        | TransitError::WindowOutOfRange { .. }
        | TransitError::IsochroneTimeOutOfRange { .. }
        | TransitError::OutsideServiceDates { .. } => StatusCode::BAD_REQUEST,
    };
    failure(status, error.to_string())
}

fn failure(status: StatusCode, error: String) -> Failure {
    (status, Json(ErrorResponse { error }))
}

fn still_loading() -> Failure {
    failure(
        StatusCode::SERVICE_UNAVAILABLE,
        "the transit feeds are still loading".to_string(),
    )
}

fn loaded_network(state: &AppState) -> Result<Arc<TransitNetwork>, Failure> {
    let transit = state
        .transit
        .as_deref()
        .ok_or_else(|| bad_request("no transit feed is loaded".to_string()))?
        .read()
        .expect("no code panics with this lock");
    if let Some(network) = &transit.network {
        return Ok(network.clone());
    }
    Err(match &transit.load_error {
        Some(error) => failure(
            StatusCode::SERVICE_UNAVAILABLE,
            format!("the transit feeds could not be loaded: {error}"),
        ),
        None => still_loading(),
    })
}

impl From<&Feed> for FeedResponse {
    fn from(feed: &Feed) -> Self {
        Self {
            file: feed.file.clone(),
            publisher: feed.publisher.clone(),
            version: feed.version.clone(),
            agencies: feed.agencies.clone(),
            service_start: feed.service_start.to_string(),
            service_end: feed.service_end.to_string(),
            stops: feed.stops,
            routes: feed.routes,
            trips: feed.trips,
            skipped_rows: SkippedRows {
                trip_under_two_stops: feed.skipped_trips_under_two_stops,
                pickup_window: feed.skipped_pickup_window_rows,
                route_or_trip_transfer: feed.skipped_route_or_trip_transfers,
            },
            stops_outside_road_network: feed.stops_outside_road_network,
            left_out_for_wheelchair: feed.left_out_for_wheelchair.into(),
        }
    }
}

impl From<LeftOutForWheelchair> for LeftOutResponse {
    fn from(left_out: LeftOutForWheelchair) -> Self {
        Self {
            trips_without_information: left_out.trips_without_information,
            stops_without_information: left_out.stops_without_information,
            entrances_without_information: left_out.entrances_without_information,
            accessible_stops_without_step_free_way: left_out.accessible_stops_without_step_free_way,
        }
    }
}

impl From<&Journey> for JourneyResponse {
    fn from(journey: &Journey) -> Self {
        Self {
            departure: local_time_with_offset(&journey.departure),
            arrival: local_time_with_offset(&journey.arrival),
            duration_s: journey.duration_s(),
            rides: journey.ride_count(),
            walk_s: journey.walk_s(),
            legs: journey.legs.iter().map(LegResponse::from).collect(),
        }
    }
}

impl From<&Leg> for LegResponse {
    fn from(leg: &Leg) -> Self {
        match leg {
            Leg::Walk(walk) => walk.into(),
            Leg::Ride(ride) => ride.into(),
        }
    }
}

impl From<&WalkLeg> for LegResponse {
    fn from(walk: &WalkLeg) -> Self {
        Self::Walk {
            departure: local_time_with_offset(&walk.departure),
            arrival: local_time_with_offset(&walk.arrival),
            distance_m: walk.distance_m,
            from: (&walk.from).into(),
            to: (&walk.to).into(),
            geometry: positions(&walk.geometry),
            steps: walk.steps.iter().map(StepResponse::from).collect(),
        }
    }
}

impl From<&RideLeg> for LegResponse {
    fn from(ride: &RideLeg) -> Self {
        Self::Ride {
            departure: local_time_with_offset(&ride.departure),
            arrival: local_time_with_offset(&ride.arrival),
            route: RouteResponse {
                short_name: ride.route.short_name.clone(),
                long_name: ride.route.long_name.clone(),
                route_type: ride.route.route_type,
                color: ride.route.color.clone(),
                agency: ride.route.agency.clone(),
            },
            headsign: ride.headsign.as_deref().map(str::to_string),
            headway_s: ride.headway_s,
            live: ride.is_live,
            alerts: ride.alerts.iter().map(|alert| (&**alert).into()).collect(),
            from: BoardingResponse {
                place: (&ride.from).into(),
                pickup_type: ride.pickup_type,
            },
            to: AlightingResponse {
                place: (&ride.to).into(),
                drop_off_type: ride.drop_off_type,
            },
            stops_between: ride
                .stops_between
                .iter()
                .map(|stop| PassedStopResponse {
                    place: (&stop.place).into(),
                    arrival: local_time_with_offset(&stop.arrival),
                })
                .collect(),
            geometry: positions(&ride.geometry),
        }
    }
}

impl From<&ServiceAlert> for AlertResponse {
    fn from(alert: &ServiceAlert) -> Self {
        let translations = |translations: &[Translation]| {
            let response = |translation: &Translation| TranslationResponse {
                language: translation.language.clone(),
                text: translation.text.clone(),
            };
            translations.iter().map(response).collect()
        };
        Self {
            header: translations(&alert.header),
            description: translations(&alert.description),
            url: translations(&alert.url),
        }
    }
}

impl From<&NamedPlace> for PlaceResponse {
    fn from(place: &NamedPlace) -> Self {
        Self {
            name: place.name.clone(),
            lat: place.coord.lat,
            lon: place.coord.lon,
        }
    }
}

fn positions(line: &[Coord]) -> Vec<[f64; 2]> {
    line.iter().map(|coord| [coord.lat, coord.lon]).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::Request;
    use itinera_graph::{Graph, SpeedProfile};
    use tower::ServiceExt;

    #[tokio::test]
    async fn transit_answers_503_until_the_feeds_are_loaded() {
        let mut state = AppState::new(Graph::build(Vec::new(), Vec::new()), SpeedProfile::car());
        state.transit = Some(Arc::default());

        for uri in [
            "/transit/feeds",
            "/transit/plan?from=0,0&to=0,1&departure=2026-12-22T08:00",
            "/transit/isochrone?lat=0&lon=0&departure=2026-12-22T08:00&max_seconds=600",
        ] {
            let request = Request::builder().uri(uri).body(Body::empty()).unwrap();
            let response = crate::router(state.clone()).oneshot(request).await.unwrap();
            assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE, "{uri}");
        }
    }
}
