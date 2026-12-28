# Itinera

A routing engine in Rust for OpenStreetMap road networks: shortest paths, contraction hierarchies, isochrones, map matching and network analysis over HTTP.

The routing crates have no C dependencies. The server's JWT stack pulls in `aws-lc-sys`. Everything ships as one `itinera` binary.

![License](https://img.shields.io/badge/license-AGPL--3.0-blue)
![Rust](https://img.shields.io/badge/Rust-2024-orange)
![CI](https://github.com/GeoLang/itinera/actions/workflows/ci.yml/badge.svg)

[Documentation](https://geolang.github.io/itinera/) · [GitHub](https://github.com/GeoLang/itinera)

## Features

- **Dijkstra and A\***: A\* uses a haversine heuristic.
- **Contraction hierarchies**: bidirectional query over a hierarchy prebuilt with `itinera preprocess`, unpacked to a full path with turn-by-turn steps.
- **Turn restrictions**: no-turn and only-turn relations from OSM and their `except` tag, enforced by routes, isochrones, travel time matrices and closest facility searches. Pedestrians ignore them.
- **Isochrones**: concave hull around the start and the nodes reachable within a time budget.
- **OSM import**: XML and PBF into a compressed sparse row graph with a reverse index, saved with postcard. A file without roads fails the import.
- **Profiles**: car, bicycle, pedestrian and truck speed tables, see [Routing Profiles](#routing-profiles).
- **Turn-by-turn**: one step for each stretch of road, with its start and the maneuver there.
- **Map matching**: the roads a GPS trace was driven on and the kilometres of each, with a hidden Markov model over the loaded graph.
- **Network analysis**: OD matrix, closest facility, busiest roads, roads cut off from the rest.
- **Public transit**: trips by bus, tram, subway, train and ferry from GTFS feeds, with walking over the road graph.
- **Delivery stop ordering**: by travel time on the road, up to 100 stops, with the road line. The order is not proven to be the fastest one. A stop beside a private driveway or a road without a way back starts at the closest road that can be entered and left, and a stop over 500 m away from it is refused. On the Toronto graph 10 stops take 1 to 5 s and 100 stops 21 to 39 s.
- **Coverage check**: a route, isochrone or network analysis point outside the loaded network is refused with a message naming the network bounds. The bounds are the ones declared in the OSM file, otherwise the node extent grown by the longest edge.

## Architecture

```
itinera/
├── crates/
│   ├── itinera-graph/    # CSR graph, nodes, edges, profiles, R-tree
│   ├── itinera-core/     # Dijkstra, A*, CH, isochrones, maneuvers, network analysis, stop ordering
│   ├── itinera-osm/      # OSM XML + PBF import, tag parsing
│   ├── itinera-match/    # HMM map matching of GPS traces
│   ├── itinera-transit/  # GTFS reading, day timetables, trip search
│   ├── itinera-server/   # Axum HTTP API
│   └── itinera-cli/      # the itinera binary: import, preprocess, serve, route, isochrone
└── docs/                 # GitHub Pages site and OpenAPI spec
```

## Quick Start

Download the [Monaco OSM extract](https://download.geofabrik.de/europe/monaco-latest.osm.pbf)
as `region.osm.pbf`. From a checkout, import it and start the router:

```bash
cargo install --path crates/itinera-cli
itinera import --input region.osm.pbf --output graph.bin
itinera serve --bind 127.0.0.1:5000 --graph graph.bin
```

In another terminal, ask for a driving route from the port to Monte Carlo
and a ten-minute isochrone. The route includes metres, seconds, and turn
instructions. The isochrone reports the reachable node count and the boundary
as latitude-longitude pairs.

```bash
curl -fsS 'http://127.0.0.1:5000/route?from=43.7345,7.4203&to=43.7397,7.4264&profile=car'
curl -fsS 'http://127.0.0.1:5000/isochrone?lat=43.7345&lon=7.4203&max_seconds=600'
```

To try contraction hierarchies, stop the server and build and load a hierarchy
for the car profile. Add `&algorithm=ch` to the route URL above.

```bash
itinera preprocess --graph graph.bin --output ch.bin --profile car
itinera serve --bind 127.0.0.1:5000 --graph graph.bin --ch ch.bin
```

A hierarchy stores travel times for the profile used to build it. A CH query
for another profile answers 400. `serve` refuses a hierarchy built from another
graph, so run `preprocess` again after each `import` of new data.

The CLI also answers single queries without a server:

```bash
itinera route --from 43.7345,7.4203 --to 43.7397,7.4264 --graph graph.bin
itinera isochrone --center 43.7345,7.4203 --max-seconds 600 --graph graph.bin
```

`route` takes `--algorithm astar|dijkstra`. `isochrone` prints a GeoJSON
Feature to stdout and a summary to stderr.

### Public transit

Put one or more GTFS zips in a directory and pass it to `serve`. The feeds load in the background, and `/transit/*` answers 503 until they are ready.

```bash
mkdir -p gtfs
cp /path/to/feed.zip gtfs/
itinera serve --bind 127.0.0.1:5000 --graph graph.bin --gtfs gtfs
curl -fsS 'http://127.0.0.1:5000/transit/feeds'
curl -fsS 'http://127.0.0.1:5000/transit/plan?from=43.7311,7.4197&to=43.7475,7.4345&departure=2026-12-22T08:30'
curl -fsS 'http://127.0.0.1:5000/transit/isochrone?lat=43.7311&lon=7.4197&departure=2026-12-22T08:30&max_seconds=900'
```

`departure` is local time in the feed's time zone, without an offset. `window_minutes=60` with it returns every good departure in the next hour. `arrival` in place of `departure` returns the latest departures that arrive by that time. All feeds must be in the same time zone. The directory is checked every minute, and a new or changed zip is loaded without a restart. If it does not load, the feeds in use stay and `load_error` in `/transit/feeds` has the reason. Most feeds cover a few weeks, and a departure outside their dates answers 400 with those dates. Trips that run past midnight on the last date are still found. `wheelchair=true` gives step-free trips only, on `/transit/plan` and `/transit/isochrone`.

`--trip-updates` and `--service-alerts` take the URL of a GTFS-Realtime feed, and can be repeated:

```bash
itinera serve --bind 127.0.0.1:5000 --graph graph.bin --gtfs gtfs \
  --trip-updates 'https://gtfsrt.ttc.ca/trips/update?format=binary' \
  --service-alerts 'https://gtfsrt.ttc.ca/alerts/all?format=binary'
```

Each is read every 30 s, and plans and isochrones then use the delays, cancellations and skipped stops. With several zips, put the name of one before the URL, like `ttc.zip=https://...`. When a feed cannot be read, its last message is used until it is 5 minutes old, then the timetable. The reason is logged.

### Docker

Tagged releases publish `ghcr.io/geolang/itinera` and prebuilt binaries for Linux and macOS on x86_64 and aarch64. The image serves `/data/graph.bin` on port 3000. If the graph is missing and `/data/region.osm.pbf` exists, it imports that first, so `/data` must be writable. GTFS zips in `/data/gtfs` are loaded too, with the live feeds in `GTFS_TRIP_UPDATES_URLS` and `GTFS_SERVICE_ALERTS_URLS`, both lists of URLs separated by spaces.

```bash
mkdir -p data
cp /path/to/region.osm.pbf data/region.osm.pbf
docker run -p 3000:3000 -v "$PWD/data:/data" ghcr.io/geolang/itinera:latest
```

`docker compose up -d` builds the image, mounts `./data` and adds Prometheus on port 9090. With `./data/region.osm.pbf` in place and no `graph.bin`, the first start imports the extract into `./data/graph.bin`.

## API Endpoints

| Endpoint | Description |
|----------|-------------|
| `GET /route?from=lat,lon&to=lat,lon` | Shortest route with turn-by-turn steps |
| `GET /nearest?lat=...&lon=...` | Nearest graph node |
| `GET /isochrone?lat=...&lon=...&max_seconds=...` | Reachability polygon |
| `GET /transit/plan?from=lat,lon&to=lat,lon&departure=...` | Trips by public transit leaving at a local time, or with `arrival` arriving by one |
| `GET /transit/isochrone?lat=...&lon=...&departure=...&max_seconds=...` | Areas reached by public transit and on foot |
| `GET /transit/feeds` | Loaded GTFS feeds, their dates and skipped rows |
| `POST /match` | Roads and kilometres driven, from a GPS trace |
| `POST /delivery/optimize` | Stop order by road time, with the road line |
| `GET /network/cut-off-roads` | Roads that no other road joins to the rest |
| `POST /network/od-matrix` | Origin-destination travel time matrix |
| `POST /network/closest-facility` | Nearest facility for each demand point |
| `GET /network/busiest-roads` | Roads that the most fastest trips use |
| `GET /health` | Health check |
| `GET /healthz`, `GET /readyz` | Liveness and readiness probes |
| `GET /metrics` | Prometheus metrics |

The full request and response shapes are in [docs/openapi.yaml](docs/openapi.yaml).

**Query parameters:**
- `profile`: `car`, `bicycle`, `pedestrian`, `truck`. Defaults to the server's `--profile`.
- `algorithm`, `/route` only: `astar` (default), `dijkstra`, `ch`.
- `concavity`, `/isochrone` only: `1.0` (default), zero or greater. Lower values follow the road network more closely, infinity gives a convex boundary.

**Public transit:** `/transit/plan` returns every journey for which no other one leaves as late and arrives as early with as few rides, ordered by arrival, or by departure with the latest first for `arrival`. `window_minutes` is 1 to 120. A journey in the window is left out when one that leaves later, also after the window, arrives as early with as few rides. `max_walk_s` (default 900, at most 1800) limits the first and the last walk. Walks between stops take at most 10 minutes, and a change takes 60 s on top of the walk. Inside a station with `pathways.txt` data, walks between platforms and to the street take the time of the pathways and go through an entrance. Without it, platforms of one station are at least 120 s apart, and a subway platform is at least 120 s from the station's entrances, or from the closest street when no entrance is listed. Any other platform is reached straight from the closest street. `transfers.txt` rows for a route or a trip and `stop_times.txt` rows with a pickup window are skipped, and so are trips with one stop. They are counted in `/transit/feeds`. Any other row that cannot be read fails the load, and `load_error` in `/transit/feeds` has the file and the line.

A ride has `live` true when its trip has a live update that is at most 5 minutes old. A delay carries to the later stops until the next update. An update that does not fit the timetable, an added trip and a replacement trip are left out. `alerts` of a ride are the ones for its trip, its route, or the stop where it starts or ends, that are active during the ride. Each has `header`, `description` and `url`, all lists of `{language, text}`.

`alerts` beside `journeys` in `/transit/plan` has the alerts that name only an agency or a `route_type`, like a strike. An alert that also names a route, a trip or a stop is only on the rides it is for. The alerts are for the agencies and route types of the rides found, and active during such a trip. When no trip is found, or only a walk, they are the ones of every agency that are active at the requested time, and the 404 has them too.

`/transit/isochrone` takes `max_seconds` from 1 to 7200 and `max_walk_s` as above, for the walk from the start and from each stop. It is for that one departure. `areas` is a list of polygons, each a list of closed rings of `[lat, lon]` with the holes after the outer ring. Each reaches 50 m past the junctions and stops that can be reached. `reachable_stops` counts the stops reached by vehicle.

`wheelchair=true` on both uses only trips with `wheelchair_accessible` 1 and gets on and off only at stops with `wheelchair_boarding` 1. A platform or entrance without a value has the one of its station. Walks leave out `steps` in the street, and stairs, escalators and entrances not marked accessible in stations. They are timed at the same 5 km/h, and slope, kerbs, surface and width are not checked. When a feed does not say whether a trip, stop or entrance is accessible, it is left out. `left_out_for_wheelchair` in the answer, and for each feed in `/transit/feeds`, has the counts: `trips_without_information`, `stops_without_information`, `entrances_without_information`, and `accessible_stops_without_step_free_way` for stops marked accessible where the feed lists no step-free way in, or none out. With no step-free trip `/transit/plan` answers 404, and the message has the counts. The first request with `wheelchair=true` after a feed is loaded takes longer, since the step-free walks between stops are computed then.

**Coordinates:** a latitude outside -90 to 90 or a longitude outside -180 to 180 answers 400 on every endpoint.

**Authentication:** with `ITINERA_JWT_SECRET` set, every endpoint except `/health`, `/healthz`, `/readyz` and `/metrics` needs an `Authorization: Bearer` header holding an HS256 JWT signed with that secret, carrying `sub`, `exp` and `role` claims. The server refuses to start when the secret is blank or under 32 bytes. With the variable unset it answers every request. `docker-compose.yml` takes it from the environment and falls back to a published development secret, so set your own before exposing the service. `openssl rand -hex 32` makes one.

**Network analysis:** points are given as `{"lat": ..., "lon": ...}` and snap to the closest point along a road open to the profile. `/network/od-matrix` takes `origins` and `destinations`, `/network/closest-facility` takes `demand_points` and `facilities`, both capped at 100 points per list and 2500 pairs per request. Costs are travel times in seconds under the requested `profile`.

```bash
curl -X POST http://localhost:5000/network/od-matrix \
  -H 'Content-Type: application/json' \
  -d '{"origins":[{"lat":48.8566,"lon":2.3522}],"destinations":[{"lat":48.8738,"lon":2.2950}]}'
```

`/network/busiest-roads` and `/network/cut-off-roads` take only `profile` and are about the whole loaded network. Each answer is computed at the first request for a profile and kept until the server stops, and requests that come in the meantime wait for that one computation. The busiest roads of Toronto (645,000 junctions) take 20 to 40 s the first time. They come from a sample of 128 start junctions, and on Toronto a share is at most 3 points off the one from 1024. A network of more than a million junctions is refused.

**Map matching:** `POST /match` takes a `trace` of 1 to 20000 `{"lat": ..., "lon": ...}` points in the order driven, and a `profile`. The path between two points follows the roads open to the profile, with one-way roads and turn bans. A point less than 50 m from the last one used is left out, since noise would add metres that were not driven, so a detour shorter than that, and the last metres of the trace, can be missing. A point with no road within 50 m is left out too. When no road joins two points, or they are more than 5 km apart, nothing is counted between them and `gap_count` goes up. The trace is not stored, and its points are not logged. A trace of 20,000 points and 1,200 km took 0.4 to 1.4 s on the Toronto graph.

```bash
curl -X POST http://localhost:5000/match \
  -H 'Content-Type: application/json' \
  -d '{"trace":[{"lat":48.8566,"lon":2.3522},{"lat":48.8570,"lon":2.3530}],"profile":"car"}'
```

**Response (route):**
```json
{
  "distance_m": 4700.0,
  "duration_s": 282.0,
  "from_snap_distance_m": 0.0,
  "to_snap_distance_m": 12.4,
  "geometry": [[48.8566, 2.3522], [48.8606, 2.3376], [48.8738, 2.2950]],
  "steps": [
    {"location": [48.8566, 2.3522], "distance_m": 1200, "duration_s": 72, "name": "Rue de Rivoli", "maneuver": "Depart"},
    {"location": [48.8606, 2.3376], "distance_m": 3500, "duration_s": 210, "name": "Champs-Élysées", "maneuver": "TurnRight"},
    {"location": [48.8738, 2.2950], "distance_m": 0, "duration_s": 0, "name": "Champs-Élysées", "maneuver": "Arrive"}
  ]
}
```

A route starts and ends at the closest point along a road open to the profile. The snap distances are how far that is from the points asked for.

## Performance

Measured with `cargo bench -p itinera-core --bench performance_targets` on a 24-core Threadripper with 128 GB RAM. The fixtures are generated street grids, since the repo ships no road network, so each row names the size actually measured. The last column keeps the original design targets at Germany scale (20M edges), which nothing here has measured.

| Operation | Measured | On | Target at Germany scale |
|--------|--------|--------|--------|
| Graph build (CSR + R-tree) | 192 ms | 262k nodes, 1.05M edges | < 60 s |
| OSM XML import | 116 ms | 4.8 MiB XML, 261k edges | none set |
| CH preprocessing | 3.6 s | 576 nodes, 1746 shortcuts | < 5 min |
| Point-to-point query (CH) | 170 us | 576 nodes, corner to corner | < 1 ms |
| Binary graph save and load | 56 ms and 90 ms | 56 MiB | < 2 s load |
| Memory | not measured | serialized size is 56 MiB at 1.05M edges | < 2 GB |

CH preprocessing time grows steeply with node count because the node ordering rescans every remaining node at each level, so the 576-node figure does not extrapolate to large graphs.

## Routing Profiles

| Profile | Motorway | Trunk | Primary | Secondary | Tertiary | Unclassified | Residential | Service | Cycleway | Footway | Steps |
|---------|----------|-------|---------|-----------|----------|--------------|-------------|---------|----------|---------|-------|
| Car, no `maxspeed` | 110 | 85 | 75 | 60 | 50 | 30 | 25 | 15 | no access | no access | no access |
| Bicycle | no access | 25 | 22 | 20 | 18 | 16 | 15 | 15 | 15 | 12 | no access |
| Pedestrian | no access | 5 | 5 | 5 | 5 | 5 | 5 | 5 | 5 | 5 | 5 |

Speeds in km/h. On a road with a `maxspeed`, cars drive at 85 % of it. `maxspeed:forward`, `maxspeed:backward`, mph and values such as `CA:urban` and `FR:zone30` are read. Without one, ramps are driven at half the speed of their class. A car loses 3 s at each `traffic_signals` or `stop` node, and 3.5 s at each intersection of three or more streets, except on motorways and trunk roads. Service roads do not count as streets there. Trucks drive like cars, but never over 90 km/h. These times are used by every endpoint, including `/match` and contraction hierarchies.

`*_link` roads take their parent's class, `road` counts as unclassified, and `living_street` as service. `path`, `pedestrian` and `corridor` count as footway. A bicycle may use a footway only with `bicycle` set to `yes`, `designated` or `permissive`. Footways and cycleways that no street open to pedestrians leads to are left out. Import skips every other `highway` value, including `track`. `/match` uses only roads open to its `profile`, so a car trace is never put on a footway. A road whose `access`, `vehicle`, `motor_vehicle`, `motorcar`, `hgv`, `bicycle` or `foot` tag is `no`, `private` or reserved for buses, farming, forestry, military or emergency use is closed to the profiles that tag covers. Pedestrians go both ways along one-way roads, every other profile follows them. Truck weight and height limits are not checked. `bike`, `foot`, `walk` and `hgv` are accepted as profile aliases.

### What drive times represent

An average drive. There is no live or historical traffic, so rush hour in a city takes longer. Turns and hills add no time.

The numbers above were chosen to fall between two other engines, OSRM with its car profile and Valhalla with the [OpenStreetMapSpeeds](https://github.com/OpenStreetMapSpeeds/schema) table of speeds from GPS traces, which its public server also gives. Those two differ from each other by 10 to 44 % at the median. The error is measured on about 105 trips of 1 to 40 km per place that were not used to choose the numbers, and nothing from Bern was used. The area is that of ten 10 minute isochrones divided by Valhalla's.

| Place | OSRM, median and 90th percentile | Valhalla, median and 90th percentile | Isochrone area |
|-------|-------|-------|-------|
| Toronto | 11 %, 22 % | 8 %, 20 % | 1.4 |
| Paris | 14 %, 30 % | 20 %, 38 % | 2.1 |
| Finger Lakes, rural New York | 5 %, 14 % | 8 %, 20 % | 1.2 |
| Bern and around | 7 %, 18 % | 8 %, 21 % | 1.3 |

In Paris the times are 14 % longer than OSRM's and 20 % shorter than Valhalla's, so drive areas there are too large if Valhalla is right.

An isochrone that starts in a car park begins at the closest road open to cars, so it can be too large at a mall.

## Maneuver Detection

| Bearing change | Maneuver |
|-------|----------|
| < 10° | Continue |
| 10° to 45° | Slight turn |
| 45° to 135° | Turn |
| 135° to 170° | Sharp turn |
| > 170° | U-turn |

A step covers a whole stretch of one road, and its `location` is where it starts. Going straight on or turning slightly starts no new step while the road name stays the same. On a road without a name, a slight turn starts one unless the OSM way is the same too.

## Development

```bash
cargo test --all
cargo fmt --all -- --check
cargo clippy --all-targets --all-features -- -D warnings
```

## License

AGPL-3.0-or-later, see [LICENSE](LICENSE).

Copyright (C) 2026 Grok Image Compression Inc.
