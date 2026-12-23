# Public transit in itinera

A checked box is built and tested, an unchecked one is not. The plan adds a
crate `itinera-transit` that reads GTFS feeds and plans trips by bus, tram,
subway, train and ferry, with walking over the existing road graph. ViewTopia's
Routing and Travel Time panels and a new GeoLang agent tool call it over HTTP.
No other GeoLang repo reads GTFS.

## What itinera has today

- `itinera_graph::Graph` is a compressed sparse row graph of OSM ways with a
  fixed travel time per edge. An edge has no departure times, so a timetable
  does not fit in it. The timetable is a separate structure, and the graph is
  used for walking.
- `ContractionHierarchy` is built for one speed profile with fixed travel
  times. Transit does not use it. The walks are at most 15 minutes long, and
  a plain search covers them.
- `TravelTimeTargets::seconds_within` is a one-to-many search with turn bans and a
  time limit. Its target map is built once for many searches.
- `reached_areas` returns a separate polygon for each part of the network that is
  reached from several starts, each with the seconds it has left.
- `isochrone` returns one concave hull around all reached nodes. A transit
  isochrone is a set of separate areas around stops, so one hull would cover
  ground nobody reaches.
- `Graph::snap_within_coverage` gives the closest point along a road open to
  the pedestrian profile. Pedestrians ignore one-way streets and turn bans, so
  a walk takes the same time in both directions.
- `highway_to_road_class` has classes for cycleways, footways and steps. Walking uses
  them and the streets.
- `itinera-match` snaps GPS traces to roads. Transit does not use it. Ride
  lines come from `shapes.txt`.
- `AppState` is built once at start, and nothing in it is replaced while the
  server runs. `run_with_permit` limits searches to one per core.
- There is no memory limit in the code or the platform compose file.

ViewTopia's `RoutingPanel` asks `/api/route` for a car route and falls back to
the public OSRM server. `TravelTimePanel` and
the `analysis.travel_time` chat action call `/api/isochrone` per band. GeoLang's
`compute_route` and `calculate_isochrones` call itinera first and public
Valhalla or OpenStreetMap after it. `TravelMode` is driving, walking or
cycling. `tests/test_travel_modes.py` checks that `compute_route` and `trade_area`
refuse `transit`.

## Phases

| Phase | What a user can do after it | Size |
|-------|-----------------------------|------|
| 1. Plan a trip | Ask the panel or the chat for a transit trip leaving at a given time, and see it on the map | large |
| 2. Pick the time | See every good departure in a time range, or arrive by a time. A new feed is used without a restart | medium |
| 3. Transit isochrones | Draw how far transit reaches in 15, 30 and 45 minutes | medium |
| 4. Step-free trips | Ask for a wheelchair trip, and walk on footways and through stations | large |
| 5. Live times | Plan with current delays and cancellations | medium |

## Feed sizes

Two real feeds were downloaded and counted on 2026-12-22. Toronto is the
[merged TTC feed](https://open.toronto.ca/dataset/merged-gtfs-ttc-routes-and-schedules/),
under the Open Government Licence Toronto. Monaco is the
[CAM bus feed](https://transport.data.gouv.fr/datasets/gtfs-3), under Licence
Ouverte 2.0, and covers the platform's default OSM extract.

| | Toronto | Monaco |
|---|---|---|
| Zip, unpacked | 118 MB, 614 MB | 0.3 MB, 2.4 MB |
| Stops with service | 9,330 | 93 |
| Trips | 198,967 | 2,441 |
| `stop_times.txt` rows | 6,408,171 | 34,001 |
| Rows at or after 24:00:00 | 722,973 | 744 |
| Latest time | 31:01:41 | 26:33:00 |
| Rows with an empty time | 0 | 0 |
| Trips on 2026-12-22 | 38,168 | 1,318 |
| `shapes.txt` points | 1,015,544 | 6,122 |
| Stop pairs within 833 m | 336,281 | 3,862 |
| `transfers.txt` | absent | absent |
| `pathways.txt` rows | 4,130 | absent |
| Dates covered | 2026-12-20 to 2027-01-02 | 2026-12-21 to 2027-01-03 |

Both feeds cover 14 days, so a feed has to be replaced about every week.

Measured on spark1, an aarch64 machine, in a container with 4 cores, with
`scripts/prove-transit.sh`:

| Toronto | Measured |
|---------|----------|
| Load of the feed, with the walks between stops | 2.8 s |
| Peak memory with the road graph alone | 182 MB |
| Peak memory with the feed, after 1,000 plans | 408 MB |
| Peak memory of `itinera serve` with both | 590 MB |
| Peak memory of `itinera serve` while the feed is replaced | 850 MB |
| First plan of a date, which builds its timetable | 26 ms |
| 1,000 plans inside the city | median 2.7 ms, 95th percentile 4.9 ms |
| 1,000 plans with a one-hour window | median 21 ms, 95th percentile 49 ms |
| 1,000 plans with an arrival time | median 4.2 ms, 95th percentile 9.8 ms |

These were measured on the graph without footways. With them it has 644,948 nodes and
1,866,384 edges in place of 296,362 and 793,074, and 134 MB on disk in place of 66 MB.
`itinera serve` with the Toronto graph and feed then peaks at 1,064 MB, in an unoptimized build
and without a feed replacement. A 45 minute isochrone takes 2 to 4 s in that build, for
81,000 to 124,000 junctions, and its answer is 0.6 to 0.9 MB.

London has 4.5 million stop times on one day
([ULTRA, table 1](https://arxiv.org/pdf/1906.04832)), so 36 MB for that day.
Germany has 48 million over its two days, so 387 MB. City and regional feeds
fit this design, and a national feed needs a larger machine.

## Reading GTFS

The reference is the [GTFS Schedule reference](https://gtfs.org/documentation/schedule/reference/),
revised 2026-11-26. Its
[revision history](https://gtfs.org/documentation/schedule/change_history/revision_history/)
lists the 2026 changes.

| File | Fields read in phase 1 |
|------|------------------------|
| `agency.txt` | `agency_id`, `agency_name`, `agency_timezone` |
| `stops.txt` | `stop_id`, `stop_name`, `stop_lat`, `stop_lon`, `location_type`, `parent_station` |
| `routes.txt` | `route_id`, `agency_id`, `route_short_name`, `route_long_name`, `route_type`, `route_color` |
| `trips.txt` | `trip_id`, `route_id`, `service_id`, `trip_headsign`, `shape_id` |
| `stop_times.txt` | `trip_id`, `stop_id`, `stop_sequence`, `arrival_time`, `departure_time`, `pickup_type`, `drop_off_type`, `shape_dist_traveled` |
| `calendar.txt`, `calendar_dates.txt` | all |
| `frequencies.txt` | all |
| `transfers.txt` | `from_stop_id`, `to_stop_id`, `transfer_type`, `min_transfer_time` |
| `shapes.txt` | all |
| `feed_info.txt` | `feed_publisher_name`, `feed_version` |

Phase 4 adds `pathways.txt`, `stops.wheelchair_boarding`, `stops.stop_access` and
`trips.wheelchair_accessible`. Fares, translations, flexible on-demand service
and in-seat transfers are left out.

Rules:

- A missing required file, a time that does not parse, or a row that points to
  an unknown stop, trip, route or service fails the load with the file, the line
  and the value.
- An empty time between two timed stops is filled in proportion to the
  straight-line distance along the stops.
- A trip with fewer than two stops is skipped and counted. Toronto has 57, all on
  route 507.
- `pickup_type` 1 bans boarding at that stop and `drop_off_type` 1 bans
  alighting. Types 2 and 3 are allowed, and the value is returned with the leg
  so the traveller knows to call.
- A `frequencies.txt` row becomes one trip per headway from `start_time`, with
  `end_time` excluded. A leg on such a trip with `exact_times` 0 has a
  `headway_s`, since its times are approximate.
- Rows with a pickup window, and `transfers.txt` rows with a route or trip, are
  skipped. `GET /transit/feeds` returns the number skipped for each reason.
- A trip whose times or `shape_dist_traveled` decrease fails the load with its
  `trip_id` and `stop_sequence`.

### Crates

- [`csv`](https://crates.io/crates/csv) 1.4.0 and
  [`zip`](https://crates.io/crates/zip) 9.10.0 read every file, column by column
  into the types of `src/timetable.rs`.
- [`gtfs-structures`](https://crates.io/crates/gtfs-structures) is not used. Its
  types have no pickup windows and no route or trip on a transfer, so those rows
  could not be skipped and counted. It loads `stop_times.txt` with three strings
  per row, about 1.1 GB for Toronto. Version 0.52.0 also depends on `zip` 8 and
  `jiff` 0.2, which would be second copies.
- [`jiff`](https://crates.io/crates/jiff) 1.1.1 for time zones, already used in
  tiletopia, fluvius and geodukt. The `tzdb-bundle-always`
  [feature](https://docs.rs/jiff/latest/jiff/index.html) puts the time zone
  database in the binary, so a slim container without `tzdata` works.

No GeoLang crate reads GTFS or holds a timetable. Crates that plan trips were
checked, and none is used:

- [`vulture`](https://crates.io/crates/vulture) 0.24.0, Apache-2.0, 2026-05-11,
  is a RAPTOR search. Its walks are straight lines between stops, and all of
  its 13 releases are from May 2026.
- [`peabiru-core`](https://crates.io/crates/peabiru-core) 0.1.10, 2026-12-14, is
  a port of R5 marked experimental, first released 2026-11-11. It has a street
  network of its own, which would be a second road graph next to itinera's.
- [`raptor`](https://crates.io/crates/raptor) 0.2.0, Apache-2.0, 2026-03-01, and
  [`transit_model`](https://crates.io/crates/transit_model) 0.56.1, 2023-05-22,
  cover the search only and the reading only.

## Days and times

GTFS times count from noon minus 12 hours on the service day, in the agency's
time zone. That is midnight except on the days the clocks change.

- All loaded feeds must have the same `agency_timezone`. A second time zone
  fails the load. `stop_timezone` does not affect stop times and is ignored.
- A service runs on a date when its `calendar.txt` row covers that weekday and
  date, or `calendar_dates.txt` adds it, and `calendar_dates.txt` does not
  remove it.
- `DayTimetable` holds every trip that can be used in the 24 hours after any
  moment of one local date: the trips of that service day, the day after, and
  the trips of earlier days that are still running after midnight. How many days
  back is worked out from the feed's latest time. Times in it are seconds from
  the start of the local date, computed through UTC.
- The search works only on a `DayTimetable`. It has no code for calendars, time
  zones or midnight.
- Trips with the same route, shape, stops and boarding rules form a line. Inside a line
  no trip overtakes another, since the search picks the first trip that has not
  left. A trip that overtakes starts a second line.
- The last four dates asked for are cached.
- A request's time has no offset and is local time in the feed's zone, as on a
  timetable at the stop. Response times have an offset. For a time that occurs
  twice, when clocks go back, the first is used.
- A date outside the feed's service dates is a 400 that names those dates.

## Walking

- Each stop is snapped to the closest road open to pedestrians when a feed is
  loaded. The straight line from the stop to that road counts as walking time
  at 5 km/h, the speed of the pedestrian profile. A stop outside the road
  network can be ridden through but not walked to. The line from the origin and
  to the destination counts in the same way. A feed with no stop inside
  the network fails to load.
- Access and egress: one search from the origin and one from the destination,
  each up to `max_walk_s`, default 900, at most 1800. The target map is built
  once per feed.
- Between stops: the same search from every stop, up to 600 s, run on all cores
  when a feed is loaded.
- A change costs the walk plus 60 s, at one stop or between two.
- Two platforms with the same `parent_station` are as far apart as `pathways.txt`
  says. Without pathways between them they are 120 s apart, or the straight line at
  5 km/h when that is longer. A subway platform without pathways is as far from its
  station's entrances, or from the closest street when the feed has no entrance.
  OpenTripPlanner adds the same [2 minutes](https://docs.opentripplanner.org/en/latest/BuildConfiguration/)
  to subway stops by default, `subwayAccessTime`. In Toronto's `pathways.txt` the walk between two
  platforms of one station has a median of 56 s and a 90th percentile of 128 s.
- `transfers.txt` changes a walk between two stops: type 1 removes the 60 s,
  type 2 makes the change at least `min_transfer_time`, type 3 removes it. A station
  in the file means all of its platforms, and a row for two platforms has priority.
- The path and turn-by-turn steps of a walk are computed with `astar` for the
  returned journeys only.

Walks between stops are one hop. The RAPTOR paper needs walks to be
transitively closed, meaning that if A to B and B to C exist then A to C does
too. The ULTRA paper reports that closing walks of up to 20 minutes gives a set
too large to use. So the search keeps two times per stop and round instead: the
arrival by vehicle, and the earliest time a traveller is ready to board. A walk
starts only from an arrival by vehicle.

[ULTRA](https://arxiv.org/pdf/1906.04832) allows walks of any length by
precomputing the useful ones. That took 18 minutes for London on 16 cores, and
has to be repeated for each new feed. It is left out.

## Search

The search is RAPTOR ([Delling, Pajor and Werneck](https://www.microsoft.com/en-us/research/wp-content/uploads/2012/01/raptor_alenex.pdf)).
Round k scans each line that passes a stop reached in round k - 1 and gives the
earliest arrival with k rides. The result is every journey for which no other
one arrives as early with as few rides.

| Method | Query on London | Preparation | Changes counted |
|--------|-----------------|-------------|-----------------|
| [RAPTOR](https://arxiv.org/pdf/1703.05997) | 6.4 ms | sort trips | yes |
| [Connection scan](https://arxiv.org/pdf/1703.05997) | 1.2 ms | sort connections | no |
| Time-dependent Dijkstra, same paper | 9.5 ms | graph | no |
| [Trip-based](https://arxiv.org/pdf/1504.07149) | 1.2 ms | 30 s on 16 threads, 375 s on one | yes |
| [Transfer patterns](https://arxiv.org/pdf/1504.07149) | 3.1 ms, on Madrid | 185 hours | yes |

The first three times are from table 4 of the connection scan paper, the last two
from table 4 of the trip-based paper, on different machines.

RAPTOR is chosen for these reasons:

- It counts rides, so a slower trip without a change is also returned. The basic
  connection scan gives the earliest arrival only. Its variant that counts rides
  is a range query.
- It needs only sorted trips. A new feed or a live delay means building a
  `DayTimetable` again. Trip-based and transfer patterns would redo their
  preparation.
- One run gives the arrival at every stop, which is what an isochrone needs.
- It extends to a time range (rRAPTOR). The paper measures 87 ms for two hours
  of departures in London.
- It is fast enough. The paper measures 3.1 ms on New York with 17,894 stops
  and 1.8 million departures. Toronto has 9,330 stops and 1.2 million on one day.

The connection scan is faster for one departure and for ranges. It is short when it
returns only arrival times, so the tests use it as a second method that must give
the same ones.

The search picks trips, and a journey then uses the stops of those trips with the
shortest walk at each change, and the first stop with the latest departure from the
origin.

There is no limit on rides. The search stops when a round improves nothing, or
when no line can beat the best arrival at the destination. Arrivals more than 24
hours after the departure are dropped.

## Code

New crate `crates/itinera-transit`, with `itinera-graph` and `itinera-core` as
dependencies:

| File | Content |
|------|---------|
| `src/feed_table.rs` | rows and columns of one file in a zip, with the file and line in errors |
| `src/feed.rs` | `read_feeds`, reading and checking |
| `src/timetable.rs` | `Timetable`: feeds, stops, routes, trips, times, shapes, services, transfers |
| `src/day_timetable.rs` | `DayTimetable`: lines, times, lines at each stop |
| `src/station.rs` | walks inside stations, from `pathways.txt` |
| `src/traveller.rs` | `Traveller`: on foot or in a wheelchair, with the stops, trips and walks each can use |
| `src/stop_walks.rs` | `StopWalks`: snapped stops and entrances, and the walks between stops |
| `src/raptor.rs` | `Search::fastest_rides` |
| `src/ride_line.rs` | the part of a shape between two stops |
| `src/journey.rs` | `Journey` and its legs |
| `src/gtfs_realtime.rs` | the GTFS-Realtime messages |
| `src/live.rs` | `LiveTimes`: updated times and alerts, matched to the timetable |
| `src/network.rs` | `TransitNetwork`, with `load`, `feeds` and `plan`, which the server calls |

`itinera-core` has a public `TravelTimeTargets` with `new(graph, points, profile)`
and `seconds_within(graph, source, limit_s)`. `/network/od-matrix` and
`/network/closest-facility` use it too.

There is no saved transit file. The server reads the zips at start, in the
background, and `/transit/*` answers 503 until they are loaded. A saved file
would add an import command, a file format and a check that it matches the graph,
and Toronto loads in 3 s without one.

`itinera serve` gets `--gtfs <directory>` and loads every `.zip` in it. Several
agencies in one city are several zips, and trips can change between them. A
missing directory or one with no zip fails the start. `docker-entrypoint.sh` adds
the flag when `/data/gtfs` has a zip.

## Replacing a feed

The server compares the names, sizes and modified times of the zips every 60 s. On a change it loads a new
`TransitNetwork` in the background and swaps the `Arc` in `AppState`. Requests
in progress finish on the old one. A feed that fails to load is logged with the
reason, the old one stays in use, and `GET /transit/feeds` returns the error.

`viewtopia/scripts/fetch-gtfs.sh` downloads each URL in `GTFS_URLS` to a temporary
file, checks that it is a zip, and moves it into `data/gtfs/`. `platform-up.sh`
calls it, and `data/README.md` has the cron line for a daily run.

## HTTP API

The routes are behind the same token check as `/route`. Without `--gtfs`, they
answer 400 with a message that no feed is loaded, except `/transit/feeds`, which
returns an empty list.

`GET /transit/feeds`:

```json
{
  "timezone": "America/Toronto",
  "load_error": null,
  "feeds": [{
    "file": "ttc.zip", "publisher": "TTC", "version": "S1000546",
    "agencies": ["TTC"],
    "service_start": "2026-12-20", "service_end": "2027-01-02",
    "stops": 9330, "routes": 224, "trips": 198967,
    "skipped_rows": {"trip_under_two_stops": 57, "pickup_window": 0, "route_or_trip_transfer": 0},
    "stops_outside_road_network": 0,
    "left_out_for_wheelchair": {
      "trips_without_information": 0, "stops_without_information": 0,
      "entrances_without_information": 0, "accessible_stops_without_step_free_way": 70
    }
  }]
}
```

`GET /transit/plan`:

| Parameter | Phase | Meaning |
|-----------|-------|---------|
| `from`, `to` | 1 | `lat,lon`, as in `/route` |
| `departure` | 1 | local time, `2026-12-22T08:30` |
| `max_walk_s` | 1 | default 900, at most 1800, for the first and the last walk each |
| `arrival` | 2 | local time to arrive by, in place of `departure` |
| `window_minutes` | 2 | with `departure`, 1 to 120 |
| `wheelchair` | 4 | `true` for step-free trips only |

```json
{
  "alerts": [],
  "journeys": [{
    "departure": "2026-12-22T08:31:00-05:00",
    "arrival": "2026-12-22T08:58:20-05:00",
    "duration_s": 1640, "rides": 1, "walk_s": 380,
    "legs": [
      {"kind": "walk", "departure": "...", "arrival": "...", "distance_m": 250.0,
       "from": {"name": null, "lat": 43.65, "lon": -79.38},
       "to": {"name": "Queen St at Bay St", "lat": 43.65, "lon": -79.38},
       "geometry": [[43.65, -79.38]], "steps": []},
      {"kind": "ride", "departure": "...", "arrival": "...",
       "route": {"short_name": "501", "long_name": "Queen", "type": 0, "color": "DA251D", "agency": "TTC"},
       "headsign": "Neville Park", "headway_s": null,
       "from": {"name": "...", "lat": 43.65, "lon": -79.38, "pickup_type": 0},
       "to": {"name": "...", "lat": 43.67, "lon": -79.3, "drop_off_type": 0},
       "stops_between": [{"name": "...", "lat": 43.66, "lon": -79.35, "arrival": "..."}],
       "geometry": [[43.65, -79.38]]}
    ]
  }]
}
```

Journeys are ordered by arrival, and with `arrival` by departure, the latest first,
since clients show or save the first one. `steps` has the shape used in `/route`. The first
departure is moved to the latest time that still catches the first ride. When
the direct walk is within `max_walk_s`, it is returned as a journey with 0 rides.
A ride's line is its part of the shape, cut by `shape_dist_traveled` or else at
the closest points in stop order. Without a shape it is straight lines between
stops. No journey is a 404, as for `/route`, with `alerts` beside `error`.

`GET /transit/isochrone` (phase 3) takes `lat`, `lon`, `departure`, `max_seconds`
(at most 7200), `max_walk_s` and `wheelchair`:

```json
{"reachable_stops": 412, "reachable_nodes": 18230, "areas": [[[[43.65, -79.38]]]]}
```

`areas` is a list of polygons, each a list of rings of `[lat, lon]`, holes
after the outer ring.

## Phase 2: several departures and arrive-by

- A time range runs RAPTOR once per departure that can be caught in the window,
  latest first, and keeps the times between runs. This is rRAPTOR. A journey is
  returned when no other leaves as late, arrives as early and has as few rides.
- The first run leaves one second after the window. Its journeys are not returned, but
  they remove a trip in the window that a later one overtakes.
- A direct walk is possible at every moment, so it is returned once, at `departure`.
- Arrivals more than 24 hours after `departure` are dropped for the whole window.
- Arrive-by runs the same search on a mirrored `DayTimetable`: times are negated,
  stop order is reversed, and boarding and alighting are swapped. A forward search
  from the departure it finds then removes needless waiting on the way.
- The trips in the 24 hours before an arrival are in the `DayTimetable` of the date
  before it, so that one is used, and its mirrored copy is cached with it.
- On the night clocks go back, Later departures in the panel skips the repeated hour,
  because a local time without an offset is always read as the first one.

## Phase 3: isochrones

- One RAPTOR run without a destination gives the arrival by vehicle at every
  stop. One pedestrian search then starts from the origin and all those stops at
  once, each with its arrival time. No walk is longer than `max_walk_s`.
- Reached nodes linked by roads form one part. Each part gets a concave hull,
  widened by 50 m in a local frame in meters. A part on one straight road is
  widened as a line. Each start has the walking time its arrival leaves it, so a
  junction reached later with more walking left is walked on from. Overlapping parts are joined with `geo::unary_union`. itinera
  already depends on `geo` 0.33, which has the hull, the widening and the union.
- The result is for one departure time. A median over a time range is left out.

## Phase 4: step-free trips and footways

- `wheelchair=true` keeps trips with `wheelchair_accessible` 1 and stops with
  `wheelchair_boarding` 1. An empty value at a platform or an entrance is taken from its
  station, as the reference defines, and an entrance needs a 1 too. A stop without a 1
  can be ridden through. The mark on generic nodes is not used, since the reference
  gives it no meaning there.
- An empty value or 0 means no information, and is left out like a 2. The answer has
  `left_out_for_wheelchair` with the number of trips, stops and entrances without
  information. With no step-free trip the 404 message has them. The Monaco feed has no
  value for any trip, so it gives walks only.
- In Toronto 70 of the 302 accessible platforms with pathways have no step-free way to
  the street in `pathways.txt`, for example both at
  Queen's Park, which has no elevator in the file. They are not reached from the street with
  `wheelchair=true`, and are counted in `accessible_stops_without_step_free_way`.
- Stairs listed in one direction and an elevator only in the other give no step-free
  way in the first direction.
- The step-free walks between stops are computed on the first request with
  `wheelchair=true`, so a server without such requests needs no memory for them. A
  `DayTimetable` with only the accessible trips counts as one of the four cached dates.
- `pathways.txt` gives the walk between platforms, and from an entrance to a
  platform. A step-free trip leaves out stairs and escalators, modes 2 and 4. In
  Toronto 561 of 4,130 rows have no `traversal_time`. Those use `length` at walking
  speed. In Toronto it is empty for all of them, so a walk with such a part takes at
  least the straight line between its ends. Without that, 1,344 of 6,544 walks in
  its stations are faster than walking speed, some of them 0 s.
- A walk whose pathways lead only the other way takes the time of that way.
- A platform with `stop_access` 0, or in a station with pathways, is reached from
  the street through the station's entrances. With `stop_access` 0 and no pathways,
  the walk from the entrance takes 120 s, or the straight line when that is longer.
  With `stop_access` 1 a stop is reached straight from the street.
- Generic nodes need no coordinates. Toronto has 2,244 without any and one with only
  a latitude.
- The OSM import has `footway`, `path`, `pedestrian`, `corridor` and `steps` for
  pedestrians, and `cycleway` for bicycles too. A bicycle uses a footway only where a
  `bicycle` tag allows it. Step-free walks leave out `steps`, which have a road class of
  their own. Footways that no street leads to are left out, since a stop or an address
  next to one has no way out. A footway that crosses a street splits it, and the signals and
  stop signs on the street are still counted between its junctions with other streets.
  In the Toronto extract these ways number about 206,000 beside about 222,000 road ways.
- Slope, kerbs and surface are not checked. The panel says so next to the switch.

## Phase 5: GTFS-Realtime

- [GTFS-Realtime](https://gtfs.org/documentation/realtime/reference/) 2.0
  `TripUpdate` messages are read every 30 s from URLs given with `--trip-updates`.
  Toronto publishes one at `https://gtfsrt.ttc.ca`.
- Each read builds today's `DayTimetable` again with the updates applied, and
  swaps it. A delay carries to later stops until the next update, `time` has
  priority over `delay`, `NO_DATA` ends a delay, `SKIPPED` bans boarding and
  alighting, and a cancelled trip is dropped. A late trip that is overtaken moves
  to another line, by the same rule as for the schedule.
- An update without a `start_date`, as in Toronto, is for the run of the trip that is closest
  to now. A trip with frequencies needs a `start_time`.
- An update whose `stop_sequence` or `stop_id` is not in the timetable is left out, and so are
  added, duplicated and replacement trips. A deleted trip is dropped like a cancelled one.
- Stops behind a vehicle that is early get a time no later than its next stop. After `NO_DATA` the
  schedule is used again, but no stop is before the one it follows.
- The updates count for the dates they name, so a plan for another date with the same trips has
  them too. The other cached dates are built again when they are asked for.
- Trip ids are kept in memory for this, about 15 MB for Toronto. Applying its updates and building
  the `DayTimetable` takes 30 ms.
- Updates older than 5 minutes are dropped, and the schedule is used. The age counts from the
  `timestamp` of the update, or of the message for a cancellation. A ride leg gets `"live": true`
  when its trip has an update.
- With several zips, a URL needs the name of its zip, `--trip-updates ttc.zip=https://...`, since
  route and trip ids of two agencies can be the same.
- A response is at most 32 MiB and 10 s. When a read fails, the last message is used until it is 5
  minutes old, and the reason is logged once.
- `ServiceAlerts` from the URLs given with `--service-alerts` are returned with a leg when they are
  for its route, its trip, or the stop where it starts or ends. Vehicle positions are left out.
- An alert that names only an agency or a `route_type` is returned once, in `alerts` beside
  `journeys`, when a journey rides a route of that agency or type and the alert is active during the
  journey. Without a ride, the alerts of every agency that are active at the requested time are
  returned, also in the 404. An alert that names a route, a trip or a stop too is only on the legs.
- Toronto publishes some detours of one route with only its agency, for example one of route 501,
  so they are returned like a strike. The message has no field that tells them apart.
- The message types are declared in `src/gtfs_realtime.rs` with
  [`prost`](https://crates.io/crates/prost) 0.14.6, only the fields that are used.
  [`gtfs-realtime`](https://crates.io/crates/gtfs-realtime) 0.2.0, 2025-07-21, and `prost-build`
  need the `protoc` program for every build, which the Docker image and the CI runners do not
  have. [`gtfs-rt`](https://crates.io/crates/gtfs-rt) 0.5.0 is from 2024-03-27.
- [`reqwest`](https://crates.io/crates/reqwest) 0.13 downloads them, as in the other GeoLang repos.

## ViewTopia

Phase 1:

- `deploy/nginx-platform.conf` gets `location /api/transit/`. Without it the path
  reaches ptolemy.
- `src/lib/transit.ts` has `transitService()` and `planTransit(from, to,
  departure)`, with `apiHeaders` and the server's `{error}` text, as in
  `travelTime.ts`. Its `request` is exported from there.
- `RoutingPanel` gets a Drive or Transit `SegmentedControl`, shown when itinera has
  a feed. When the feeds are loading or did not load, Transit shows the reason. Transit shows a date and time field, set to
  the current time in the feed's zone.
- Each journey is a row with its departure, arrival, duration and number of
  changes. The chosen one shows its legs, for example "501 Queen from Queen St at
  Bay St to Queen St at Beech Ave, 08:35 to 08:58, 14 stops". The agency names are shown under the results.
- A journey that arrives over 60 minutes after the earliest one is left out, and the
  panel shows how many were.
- The chosen journey is one agent layer, a line per leg with `stroke` set to the
  route colour and grey for walks. Closing the panel removes it.
- A transit request never falls back to OSRM, which would return a car route.
- `scripts/fetch-gtfs.sh`, `GTFS_URLS`, `data/gtfs/` in `.gitignore`, and the
  Monaco feed as the default next to the Monaco extract.

Phase 2 adds Leave at or Arrive by, and Later departures. Phase 3 adds `transit`
and a time to the service area side of `TravelTimePanel` and to
`analysis.travel_time`. The OD matrix keeps the four road profiles. Phase 4 adds a
Wheelchair switch. Phase 5 marks live legs and shows alerts, the ones for a whole agency above the trips.

## Agent tool

`geolang/src/agents/tools/plan_transit_trip.py` is a new tool. `compute_route`
returns one line and a distance, and this one returns timed legs, so `transit`
stays refused there and its description points to the new tool.

- Arguments: `origin`, `destination`, `departure` as local time, and
  `output_filename`. Without `departure` the tool reads the zone from
  `/transit/feeds`, uses the current time, and the answer includes that time.
  `arrival` comes in phase 2, `wheelchair` in phase 4.
- The answer lists the legs of up to three journeys, and the legs of the first are
  saved as a GeoPackage with one row per leg.
- An error from itinera is returned as text. There is no Valhalla fallback.
- `PERSONA` in `agent_manager.py` gets one line that sends bus, train, subway and
  "public transport" questions to this tool.
- Phase 3 adds `transit` and `departure` to `calculate_isochrones`, with no
  OpenStreetMap fallback for that mode. `tests/test_travel_modes.py` checks today that
  it refuses `transit`, so that case is removed there.

## Parts

Phase 1:

- [x] `itinera-transit` with `read_feeds`, `Timetable` and `FeedError`.
- [x] `DayTimetable` with service dates, clock changes, trips after midnight and
      lines without overtaking.
- [x] `TravelTimeTargets` in `itinera-core`, with `travel_times` moved onto it.
- [x] `StopWalks` with `transfers.txt` and the same-station time.
- [x] `fastest_rides`, journeys, walk paths and ride lines.
- [x] `--gtfs`, background loading, `GET /transit/feeds`, `GET /transit/plan` and
      the entrypoint.
- [x] `docs/openapi.yaml`, README and CHANGELOG.
- [x] ViewTopia: nginx, `transit.ts`, `RoutingPanel`, `fetch-gtfs.sh`, compose files
      and `data/README.md`.
- [x] GeoLang: `plan_transit_trip`, the persona line, the `workflows.py` progress
      text, the `tool_sweep` sample and `docs/api_reference.md`.

Phase 2:

- [x] `window_minutes`, the mirrored timetable and `arrival`.
- [x] Feed replacement without a restart.
- [x] The panel controls and the tool's `arrival`.

Phase 3:

- [x] `GET /transit/isochrone` with separate areas.
- [x] `TravelTimePanel`, `analysis.travel_time` and `calculate_isochrones`.

Phase 4:

- [x] Footways and steps in the OSM import, the profiles and the graph format.
- [x] `pathways.txt`, entrances and `stop_access`, without the step-free part.
- [x] `wheelchair` in the API.
- [x] `wheelchair` in the panel.
- [ ] `wheelchair` in the tool.

Phase 5:

- [x] Trip updates applied to today's `DayTimetable`.
- [x] Alerts and live marks in the API and the panel.
- [ ] Live marks and alerts in the tool.

## Tests

Most tests share one fixture, feed text and graph built in the test. The road
runs straight east along the equator from x = 0 to x = 20,000 m with a junction
every 500 m. Walking 1 m takes 0.72 s. The zone is America/Toronto and the service
runs on weekdays. Stops are A at 0, B at 5,000, C at 10,000, D at 10,250 and
E at 15,000. Trips:

| Route | Departures | Stops |
|-------|------------|-------|
| 1 | A 08:00, 08:10, 08:20 | B after 10 min, C after 20 min |
| 2 | D 08:22, 08:23, 08:24, 08:32 | E after 10 min |
| 3 | A 08:05 | E at 08:50 |

Phase 1, `itinera-transit`:

- [x] A to E at 2026-12-22T07:55 gives two journeys. One has 2 rides, 08:00 to
      08:34: C at 08:20, 180 s of walking to D, 60 s for the change, and the 08:24
      trip caught to the second. The other has 1 ride, 08:05 to 08:50.
- [x] From x = 250 to C at 07:50, the first walk is 180 s, the departure is
      07:57:00 and the arrival 08:20:00.
- [x] From x = 0 to x = 1,000 gives a walk of 720 s with 0 rides. With `max_walk_s`
      600 it gives no journey.
- [x] One-hop walks: stops O at 0, P at 5,000, Q at 5,400 and R at 6,100, one trip
      from O to P arriving 08:00, one from O to Q arriving 08:06, and a trip from R at 08:16.
      The journey rides to Q and walks 504 s to R. Walking P to Q reaches Q at
      08:04:48 and must not hide the 08:06 arrival. P to R is 792 s and does not
      exist.
- [x] A trip that overtakes: 08:00 to 08:30 and 08:05 to 08:20 on the same stops
      give two lines, and leaving at 07:58 arrives at 08:20.
- [x] After midnight: a Monday-only trip at 25:10:00. At 2026-12-22T01:00, a Tuesday,
      it leaves at 2026-12-22T01:10:00-05:00. At 2026-12-21T01:00 there is no journey.
- [x] Clock changes: on 2027-03-14 the stop time 08:00:00 is 08:00:00-04:00 and
      01:30:00 is 00:30:00-05:00. On 2027-11-07 the stop time 01:30:00 is
      01:30:00-05:00.
- [x] Calendars: `calendar_dates.txt` removes the weekday service on 2026-12-25 and
      adds a Sunday service, and only the Sunday trips run. A feed with only
      `calendar_dates.txt` works. 2027-02-01 on a feed that ends 2027-01-02 is an
      error with both dates.
- [x] Empty times: stops at 0, 1,000 and 3,000 m with 08:00 and 08:06 at the ends
      give 08:02 in the middle.
- [x] `frequencies.txt` from 06:00:00 to 07:00:00 every 900 s gives trips at 06:00,
      06:15, 06:30 and 06:45.
- [x] `pickup_type` 1 at B: a trip from B to C is not found. `drop_off_type` 1 at C:
      a trip from A to C is not found.
- [x] `transfers.txt` from C to D: type 1 catches the 08:23 trip and gives 08:33 at
      E, type 2 with 300 s gives the 08:32 trip and 08:42, type 3 leaves only route 3.
- [x] Two platforms with one `parent_station` are 120 s apart, and the change needs
      180 s. Two that are 250 m apart are 180 s apart.
- [x] An unknown `stop_id` on line 3 of `stop_times.txt` fails with the file, the line
      and the id. Two feeds in different zones fail. A feed with every stop
      outside the network fails.
- [x] Two feeds with the same stop and trip ids load side by side, and a journey
      changes from one to the other.
- [x] A ride from B to C on an L-shaped shape has the bend and starts and ends at
      the stops, with `shape_dist_traveled` and without.

Phase 1, `itinera-core` and `itinera-server`:

- [x] `TravelTimeTargets::seconds_within` from x = 250 with 400 s reaches targets at 0 and
      750 in 180 s and 360 s, and not the one at 1,000. The `/network/od-matrix`
      tests pass unchanged.
- [x] `/transit/plan` returns the A to E body above, 400 without a feed, 503 while
      loading, 400 without `departure`, 401 without a token when a secret is set,
      and 404 when nothing is found. `/transit/feeds` is `[]` without a feed.

Phase 1, real feeds, `scripts/prove-transit.sh`, run on the build machine:

- [x] On both feeds, 1,000 random stop pairs and 1,000 random pairs of points near
      stops have the same rides and arrivals from RAPTOR and from a connection scan
      that counts rides. The scan is in `src/real_feeds.rs` and reads the zip and the
      calendars with code of its own. It uses the same walks. The dates are
      2026-12-22, 12-25, 12-27 and 2027-01-01.
- [x] Monaco has 93 stops with service, 2,441 trips and 1,318 on 2026-12-22, and
      Toronto 9,330, 198,967 and 38,168. The two zips are stored by checksum, since
      the published ones change every week.
- [x] Toronto loads inside a 2 GB memory limit with the Toronto graph loaded, and the
      load time is printed.
- [x] The median of 1,000 address-to-address plans in Toronto is under 100 ms.
- [x] 50 Toronto address pairs are planned here and in
      [OpenTripPlanner](https://www.opentripplanner.org/) 2.10.0 on the same feed and
      extract, with the same walking speed, change time and longest walks. Both answer
      all 50. The median difference is -9 s, and 41 arrivals are within 300 s. The other 9:

| Pairs | itinera arrives | Cause |
|-------|-----------------|-------|
| 21, 22 | 450 and 431 s earlier | Eglinton and Kennedy have no pathways either. A change of platform is 148 s and 120 s here, and 386 s and 227 s in OpenTripPlanner |
| 44 | 653 s earlier | The pathways of Dundas West lead out of its subway platforms and not into them. They are used in both directions here, and OpenTripPlanner does not board there from the street |
| 20, 25, 27, 38, 45 | 321 to 1,351 s earlier | OpenTripPlanner needs more time on the street and misses a bus or streetcar. 27 was not examined |
| 37 | 406 s later | Route 9 becomes route 8 at Warden, an in-seat transfer, which is left out |

      Every ride in the 50 trips is in the feed.

Phase 1, ViewTopia and GeoLang:

- [x] `tests/unit/transit.test.ts`: the request has the local time without an
      offset, `[lat, lon]` becomes `[lon, lat]`, and a 400 throws the server's text.
- [x] `tests/unit/routing-panel.test.tsx`: no Transit choice without a feed, both
      journeys are listed, choosing one draws its legs in the route colour, and a
      failed plan never calls `route`.
- [x] A new `tests/e2e/panels/routing.spec.js` plans a trip on the Monaco stack and reads
      the ride line back from the map.
- [x] `tests/test_plan_transit_trip.py`: the legs are in the text, the GeoPackage has
      one row per leg, a missing departure uses the zone's current time, and a 400
      is returned as text with no request to Valhalla.
- [ ] `test_a_trip_by_bus_uses_the_timetable` in the natural-language evals: "How do I
      get from X to Y by bus" calls this tool.

Phase 2:

- [x] A to C from 07:55 with a 30 minute window gives 08:00 to 08:20, 08:10 to 08:30
      and 08:20 to 08:40.
- [x] A to E arriving by 08:35 gives 08:00 to 08:34. By 08:45 it gives 08:00 to 08:34
      too, and not the 08:42 arrival with a longer wait at D.
- [x] On both real feeds, a one-hour window between 100 pairs of points has the same
      journeys as the connection scan started at every minute, at every departure found and
      one second after it. Journeys that leave after the window are left out of both.
- [x] For the same pairs, the connection scan finds the same fewest rides and arrival from
      each departure that an arrival time gives, and needs more rides, or finds nothing in
      time, one second later.
- [x] Moving a new zip into the directory changes `version` in `/transit/feeds`. A
      broken zip sets `load_error`, and plans still work.

Phase 3:

- [x] From x = 0 at 08:00 with 1,800 s and route 1 only, the reached junctions are 0,
      500 and 1,000, then 4,000 to 6,000, then 9,500 to 10,500, which is 11 in three
      areas. Their sizes are 107,854, 207,854 and 107,854 square meters within 1%.
- [x] With 600 s and no departure before 09:00, the area is the walk alone.
- [x] `analysis.travel_time` with `transit` draws one feature per band.
- [x] In Toronto, 540 random places around 3 starts are inside the area of 15, 30 or 45 minutes
      exactly when `/transit/plan` arrives in time, but for 22.

Phase 4:

- [x] `wheelchair=true` skips the 08:00 trip when only the 08:10 one is accessible,
      and gives nothing when the feed has no accessibility values.
- [x] A platform with an empty value takes its station's value.
- [x] A platform with pathways is reached through its entrance, with the time of each
      direction, and one with `stop_access` 1 is not. A row with an unknown `stop_id` or
      `pathway_mode` fails the load with its line.
- [x] 100 m without a time are 72 s, and a walk with a part without a time or a length
      takes at least the straight line.
- [x] A station with stairs of 30 s and an elevator of 90 s gives 30 s, and 90 s with
      `wheelchair=true`.
- [x] A footway of 100 m between two roads is used by pedestrians and not by cars.
- [x] A subway platform without pathways is 120 s from the street, or from the entrance.
- [x] In Toronto, 79 of 81 car and truck routes have the same time with footways in the graph.
      The other two are 6 and 8 s shorter.
- [x] `steps` are left out with `wheelchair=true`.
- [x] In Toronto 1,000 stop pairs and 1,000 pairs of points have the same `wheelchair=true`
      journeys from RAPTOR and the connection scan, and every ride starts and ends at a stop that
      `stops.txt` marks accessible.
- [x] 1,000 Toronto plans with `wheelchair=true` have a median of 4.4 to 5.1 ms, as without it. The
      first one takes 0.4 s, and the walks and the timetable add 39 MB.

Phase 5:

- [x] A 300 s delay at A on the 08:00 trip gives C at 08:25, the 08:32 trip and 08:42
      at E.
- [x] Cancelling the 08:00 trip leaves only route 3 at 08:50, since the 08:10 trip
      reaches D at 08:34 with the change.
- [x] A skipped C removes it as a place to get off. Updates 6 minutes old are ignored.
- [x] An update that does not fit the timetable, or has a time over a day away, is left out.
- [x] A live feed is requested once per interval, not per plan. A web page, a 500, a cut-off
      message and one over 32 MiB leave the timetable in use.
- [x] Toronto's feeds of 2026-12-23 10:52 were read once by hand. 1,710 of 1,724 trips in the bus and
      streetcar feed and all 102 in the subway feed are in `trips.txt`. Of 384 live rides planned
      from them, 381 arrive at a time that is in the feed for that stop.

## Open questions

1. Should footways be imported before transit or in phase 4? They change walking and
   cycling results for every user and nearly double the graph. Recommendation:
   phase 4. Trips work on roads alone, with some walks longer than they are.
2. Should a wheelchair trip include stops and trips whose accessibility is unknown?
   The Monaco feed has no value for any trip, so leaving them out gives no
   wheelchair trips there. Recommendation: leave them out, and return a message that
   the feed has no accessibility data.
3. May itinera download live updates itself in phase 5? It makes no outgoing requests
   today. The alternative is a separate process that writes files for it.
   Recommendation: itinera downloads them, only from the URLs given at start.
4. Which feeds does the hosted Toronto setup need besides the TTC, for example GO
   Transit and MiWay? Each has a licence to check and adds memory. Recommendation:
   the TTC alone in phase 1, and GO Transit next.
