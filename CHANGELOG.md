# Changelog

All notable changes to this project will be documented in this file.

## [Unreleased]

## [0.6.0] - 2026-12-30

- 2026-12-28: `POST /match` returns the roads and kilometres driven, along the road network, where it
  joined the snapped points with straight lines. It takes 20,000 points and the profiles of the other
  routes.
- 2026-12-28: `POST /delivery/optimize` orders stops by road time and returns the road line. At most
  100 stops, was 500.
- 2026-12-28: `GET /network/busiest-roads` and `GET /network/cut-off-roads` replace
  `POST /network/betweenness` and `POST /network/components`.
- 2026-12-28: travel time tables are about three times faster.

## [0.5.0] - 2026-12-24

- 2026-12-23: `itinera serve` takes `--trip-updates` and `--service-alerts` with GTFS-Realtime URLs,
  read every 30 s. Trips and isochrones use the delays, cancellations and skipped stops, and a ride
  in `GET /transit/plan` has `live` and `alerts`. The Docker image takes the URLs in
  `GTFS_TRIP_UPDATES_URLS` and `GTFS_SERVICE_ALERTS_URLS`.
- 2026-12-23: `GET /transit/plan` returns the alerts for a whole agency or route type once in `alerts`,
  also in the 404 when no trip is found.
- 2026-12-23: `GET /isochrone` and `itinera isochrone` obey turn restrictions.
- 2026-12-23: `POST /match` matches a `walking` or `cycling` trace on the roads and paths open to that
  profile, and `driving` on roads open to cars, or to trucks with `--profile truck`. The first
  request with a profile takes longer. Points with no road nearby are left out of `matched_route` and
  `total_distance_m`.
- 2026-12-23: `no_entry` and `no_exit` restrictions with several `from` or `to` ways ban the turn for
  each of them. Import again to get them.
- 2026-12-23: a `transfers.txt` row for two platforms overrides a "not possible" row for their station.
- 2026-12-23: trips after midnight on a feed's last service day are found.
- 2026-12-23: every endpoint answers 400 for a latitude or longitude out of range. `POST
  /delivery/optimize` could drop the connection.
- 2026-12-23: `.osm` files with single-quoted attributes, such as those from JOSM, are imported, and
  names no longer keep `&amp;`. Objects marked `action='delete'` are not imported. An import without
  roads or with broken XML fails.
- 2026-12-22: `GET /transit/plan` and `GET /transit/isochrone` take `wheelchair=true` for step-free
  trips. Only trips and stops marked accessible are used, and walks leave out steps, stairs and
  escalators. What a feed has no information for is left out and counted in
  `left_out_for_wheelchair`, also in `GET /transit/feeds`.
- 2026-12-22: a `wheelchair_boarding` or `wheelchair_accessible` value other than empty, 0, 1 or 2
  fails the feed load with its line.

## [0.4.0] - 2026-12-22

- 2026-12-22: each route step has a `location`, the `[lat, lon]` where it starts, in `GET /route`
  and in the walks of `GET /transit/plan`. Steps that go straight on or turn slightly along one
  road are one step.
- 2026-12-22: `GET /transit/isochrone` returns the areas reached by public transit and on foot from a
  point at a departure time, as separate polygons.
- 2026-12-22: footways, paths, pedestrian streets, corridors, steps and cycleways are imported.
  Pedestrian and bicycle routes, isochrones and the walks of transit trips use them. Car and truck
  times stay the same. Graph and hierarchy files have a new format, so import and preprocess again.
- 2026-12-22: `/network/betweenness` samples only junctions with a road open to the profile.
- 2026-12-22: a subway platform without `pathways.txt` is at least 120 s from its station's entrances,
  or from the closest street when the feed has no entrance. It was reached straight from the street.
- 2026-12-22: car and truck times follow `maxspeed`, and add a delay at signals, stop signs and
  intersections. Before, each road class had one near free-flow speed, and a 10 minute drive in
  Toronto covered 10 times the area Valhalla gives. The README has the error against OSRM and
  Valhalla. `/match` uses the same times.
- 2026-12-22: `service` and `living_street` are a road class of their own, `service`, and are
  driven at 15 km/h.
- 2026-12-22: isochrone boundaries follow the roads more closely, the default `concavity` is 1.0.
- 2026-12-22: graph and hierarchy files have a new format. An older file is refused with the
  command that rebuilds it.

## [0.3.0] - 2026-12-22

- `itinera serve --gtfs <directory>` loads GTFS feeds, and `GET /transit/plan` plans trips by
  public transit leaving at a given time. `GET /transit/feeds` lists the feeds. The Docker image
  loads the zips in `/data/gtfs`.
- `GET /transit/plan` takes `window_minutes` for every good departure in a time range, and `arrival`
  in place of `departure` for the latest departures that arrive by a time.
- The directory given with `--gtfs` is checked every minute, and a changed zip replaces the loaded
  feeds without a restart. A zip that does not load is reported in `load_error`, and the old feeds
  stay in use.
- Walks between the platforms of a station, and between a platform and the street, follow
  `pathways.txt` and the station's entrances where the feed has them. `stop_access` in `stops.txt`
  is used too.
- A change between two platforms of one station without `pathways.txt` takes at least the straight
  line at walking speed. It took 120 s for platforms up to 276 m apart.
- `itinera isochrone` prints only GeoJSON to stdout, and its summary to stderr. A failing command
  prints the error's message, such as the command that rebuilds an old graph file.

### Security

- The server refuses to start when `ITINERA_JWT_SECRET` is blank or under 32 bytes. Before, a
  blank one refused every token. `docker-compose.yml` takes the secret from the environment and
  falls back to a published development secret.

## [Unreleased] - 2026-12-21

- Routes, isochrones, the OD matrix and closest facility start and end at the closest point
  along a road open to the profile, where they used to start and end at an intersection.
  Snap distances are to that point. `/network/od-matrix` no longer returns `origin_node` and
  `destination_node`, `/network/closest-facility` no longer returns `demand_node` and
  `facility_node`, and `reachable_nodes` is 0 when no intersection is in reach.
  `Graph::snap_within_coverage` returns a `RoadPoint`. Saved files stay valid.

## [Unreleased] - 2026-12-17

### Fixed

- A route was drawn as straight lines between intersections, across blocks and
  water. It now follows the bends of each road. Left and right turns are worked
  out from the road's shape at the junction, where a curved road used to give
  the wrong turn.
- Routes went the wrong way around roundabouts that have no `oneway` tag, and
  against traffic on `oneway=-1` streets.
- An extract with missing nodes, such as `osmium extract -s simple` writes, gave
  routes through the wrong places and could crash an isochrone.
- `/delivery/optimize` with `return_to_depot: false` could return a longer order
  than the one it started from, because the trip back was counted.
- With two roads between the same two intersections, a route could show the
  distance and name of one road and the travel time of the other. With
  `algorithm=ch` it could also be drawn through a banned turn.
- Near a banned turn, `algorithm=ch` could return a longer route than `dijkstra`,
  or no route. It now returns the same travel time. Junctions with a turn ban get
  no shortcuts through them, so `itinera preprocess` writes a larger file for a
  network with many bans.
- On a network with more than 65,536 intersections, `algorithm=ch` could return a
  longer route or no route.
- A `no_u_turn` along one way also banned driving straight on along it. It now bans
  only turning back.
- Cars were routed over private roads, roads closed to motor vehicles and bus roads.
  The `access`, `vehicle`, `motor_vehicle`, `motorcar`, `hgv`, `bicycle` and `foot`
  tags now close a road to the profiles they cover.
- Pedestrians were held to one-way streets and turn restrictions, which made walking
  routes longer and walking isochrones smaller. A restriction's `except` tag is now
  read, so `except=bicycle` lets bicycles turn.
- A point could snap to a node further away than the nearest one, because degrees of
  longitude and latitude were compared as equal lengths. It could also snap to a road
  closed to the profile, such as a motorway for a walker, and get a 404. `/route` now
  returns `from_snap_distance_m` and `to_snap_distance_m`, and `/isochrone` returns
  `snap_distance_m`.
- `/network/od-matrix` and `/network/closest-facility` lost a point, or gave it the
  index of another, when two points were nearest to the same intersection.
- One heavy request per CPU core stopped the server from answering anything else,
  `/health` included. Network analysis now gets half the cores, and the matrix runs
  one search per origin instead of one per pair.
- A trace point with no road nearby made `/match` put every later point on the wrong
  road. A trace also left its road for a parallel one too easily.
- `algorithm=ch` with another profile than the hierarchy's returned a wrong travel
  time. It now answers 400, and `itinera serve` refuses a hierarchy built from another
  graph.
- A road with a shape node missing from the file was too short. It now runs straight
  between the nodes around the missing one.

Run `itinera import` again, then `itinera preprocess`. Files written before this
version have the roundabout, `oneway=-1` and missing node faults and no access tags,
so they are refused with an error that gives the command. In the container, delete
`/data/graph.bin` and restart.

### Changed

- `ContractionHierarchy::query` returns a `Route`. `route_from_edges` replaces
  `route_from_path`, `way_direction` replaces `is_oneway`, `detect_maneuver`
  takes the two edges, and `annotate_maneuvers` is removed.
- `Node::ch_level` and `ContractionHierarchy::node_order` are replaced by
  `ContractionHierarchy::node_levels`. The files start with `itinera-graph-v5` and
  `itinera-ch-v5`.
- `Edge` has `runs_against_way` and `open_to`, and an import writes two edges for every
  road. `TurnRestriction` has `is_straight_on` and `applies_to`, and
  `Graph::restrictions` is a map from node to restrictions, filled with
  `Graph::add_restriction`. `Graph::turn_is_banned` takes two `DirectedWay` and a mode,
  and `Graph::snap_within_coverage` takes a profile.
- `ContractionHierarchy::query` has no profile argument, it uses the one the hierarchy
  was built with. `AppState::with_ch` returns a `Result`.
- `Graph::is_turn_restricted`, `Graph::add_shortcut`, `Graph::rebuild_reverse_index`
  and `EdgeId` are removed, nothing called them.

## [Unreleased] - 2026-12-01

### Changed

- graph.bin and the contraction hierarchy file are written with postcard
  instead of bincode, which RUSTSEC-2025-0141 marks unmaintained. Each file
  starts with `itinera-graph-v2` or `itinera-ch-v2`. A file written by an
  earlier build fails to load with an error naming the command that rebuilds
  it: run `itinera import` for graph.bin, then `itinera preprocess` for the
  hierarchy. In the container, delete `/data/graph.bin` and the entrypoint
  imports `/data/region.osm.pbf` again on the next start.

## [Unreleased] - 2026-11-05

### Fixed

- An `ITINERA_JWT_SECRET` that is set but not valid UTF-8 stops the server at
  startup with an error naming the variable. It used to count as unset, which
  turned auth off.

## [Unreleased] - 2026-11-04

### Changed

- Token checks moved to the `platform-auth` crate. The open routes and the `role`
  requirement are the same. `ITINERA_JWT_SECRET` is read once when the router is
  built instead of on every request. These tokens now get a 401 where they used
  to pass: an empty `sub`, a non-string `name`, a non-string `aud`, any
  `token_use` claim, and an `agora_use` or `geolang_use` claim. With
  `ITINERA_JWT_SECRET` set to an empty or whitespace-only string, every token is
  refused on the closed routes, where a token signed with that key used to pass.
- `jsonwebtoken` moved from 9 to 11 with the `aws_lc_rs` backend, and `ring` is
  no longer in the server build. `aws-lc-sys` still needs a C compiler.
- CI and the release workflow call the reusable workflows in `GeoLang/.github`.
  The `itinera-<target>.tar.gz` archives and the image tags are unchanged.

### Removed

- The `itinera_server::auth` module.

## [Unreleased] - 2026-09-20

### Added

- `Graph::coverage`, the area the loaded network answers for, and
  `Graph::snap_within_coverage`, the nearest-node lookup that respects it. A PBF
  import reads the `HeaderBBox` out of the OSMHeader blob and an XML import
  reads the `<bounds>` element, both landing in `Graph::declared_bounds`, so
  graph.bin carries the bounds the file itself declares. A file with no bounds,
  which is what osmium writes without `--set-bounds`, falls back to the extent
  of the graph's own nodes grown by the longest edge in the graph, computed once
  on first use. A point within one edge of the outermost node can still sit on a
  road of this network, which is what coverage is asking.

### Fixed

- `route_from_path` appends a zero-length `Arrive` step after the last edge,
  named after the last edge's road. `Arrive` used to replace the maneuver on the
  last edge, so the final turn was lost and a one-edge route had no `Depart`.
  Routes now have one more entry in `steps` than they have edges.
- Route, isochrone, od-matrix and closest-facility refuse a point outside the
  coverage instead of snapping it to whatever node is nearest. Against a Monaco
  extract, `GET /isochrone?lat=43.647&lon=-79.41&max_seconds=600` returned the
  Monaco isochrone, 1292 nodes around 43.72, 7.41. It now answers 400 with
  "origin 43.647, -79.410 is outside the loaded road network", followed by the
  coverage as "(lon <min> to <max>, lat <min> to <max>)". A point inside the
  coverage snaps to the nearest node as before, at any distance. `/nearest` is
  unchanged and still answers for any point, reporting how far the node is.
- `itinera route` and `itinera isochrone` refuse an out-of-coverage point with
  that same message, where they used to snap to the nearest node anywhere in the
  graph.

### Changed

- graph.bin gained the declared bounds field, so a file written by an earlier
  build fails to load with "io error: unexpected end of file". Rebuild it with
  `itinera import`.

## [Unreleased] - 2026-09-16

### Fixed

- Public docs audited against the code. The README drops "Blazing fast" and the
  claim that itinera brings the performance of C++ routing engines, which no
  benchmark here measures, and the Contraction Hierarchies bullet now names the
  576-node grid the 170 us came from instead of continental-scale networks. On
  docs/index.html the unit test stat goes from 105 to 102, matching the
  attribute count and the badge, and the line count from ~9K to ~8K.

## [Unreleased] - 2026-09-02

### Removed

- `itinera_server::api_keys`, the in-memory API key store with its permissions,
  token bucket and daily counter. Nothing called it, and authentication is the
  bearer JWT behind `ITINERA_JWT_SECRET`. The `hex` module it was the only user
  of goes with it, along with the `sha2` and `chrono` dependencies.

## [Unreleased] - 2026-08-31

### Added

- A criterion bench suite (`performance_targets` in itinera-core) covering
  graph build, OSM XML import, CH preprocessing and query, isochrones and the
  binary round trip, on generated street grids sized in each bench id. The
  README performance table now quotes numbers measured with it on an idle
  24-core machine instead of unmeasured design targets.

### Fixed

- `ContractionHierarchy::query` can traverse shortcuts. A shortcut edge is stored with road
  class 0, which every speed profile maps to 0 km/h, so `edge_weight` reported it as
  unreachable and both directions of the search skipped it. On any graph whose contraction
  adds shortcuts, that left the query returning no route at all, or one slower than Dijkstra
  finds on the same graph. A shortcut now costs the travel time recorded when it was built.
  Only grids of identical streets escaped it, because contraction adds no shortcut there,
  and those were the only graphs the tests covered.

## [Unreleased] - 2026-08-30

### Added

- `POST /match` snaps a GPS trace to the loaded routing graph. `itinera-match` was a
  library with no way to reach it and no road network to match against, so the server
  now builds one `RoadNetwork` from the graph at startup, one segment per road with the
  way's name, class and profile speed. A trace holds 1 to 1000 points, the profile is
  `driving`, `walking` or `cycling`, and `search_radius_m` defaults to 50 and is capped
  at 1000.
- `RoadNetwork` indexes its segments in an R-tree. `candidates()` scanned every segment
  for every trace point, which a graph-sized network cannot afford on a request path.

## [Unreleased] - 2026-08-12

### Changed

- README drops the WASM-capable claim (no wasm crate) and the 74-test badge
  (84). Docs match: truck is a speed table, not weight tags.
- sha2 on 0.11. API key digests are hex encoded by a local module instead of
  `{:x}`, which digest 0.11 no longer implements, and a golden test pins the
  string so a stored hash still matches.

## [Unreleased] - 2026-08-09

### Changed

- The isochrone boundary is a concave hull instead of a convex one. A convex hull
  spans every bay and dead end in the street network, so a `GET /isochrone` over an
  L or U shaped network claimed reach over ground no road touches. `isochrone()`
  takes a `concavity` argument and the endpoint takes an optional `concavity` query
  parameter, both defaulting to 2.0. Lower values hug the network more closely,
  infinity reproduces the old convex boundary.

### Fixed

- `itinera isochrone` emits a valid GeoJSON geometry. It fed the boundary ring
  straight into a `Polygon`, but the ring is open and a GeoJSON linear ring has to
  be closed and hold at least four positions, so every isochrone the CLI printed
  was rejected by strict readers. The ring is now closed, and a boundary of one or
  two points comes out as a `Point` or `LineString` rather than a broken polygon.

## [Unreleased] - 2026-08-02

### Added

- HTTP endpoints for the network analysis already in `itinera-core`: `POST /network/components`,
  `POST /network/od-matrix`, `POST /network/closest-facility`, `POST /network/betweenness`.

## [0.1.0] - 2026-05-30

### Added

- Initial release.
