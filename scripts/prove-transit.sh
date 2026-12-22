#!/usr/bin/env bash
# usage: scripts/prove-transit.sh <directory>, needs toronto.zip, toronto.osm.pbf, monaco.zip and monaco.osm.pbf in it
set -euo pipefail
cd "$(dirname "$0")/.."
ITINERA_TRANSIT_PROOF_DATA=$(realpath "$1")
export ITINERA_TRANSIT_PROOF_DATA
target=${CARGO_TARGET_DIR:-target}
bind=127.0.0.1:5387

(cd "$ITINERA_TRANSIT_PROOF_DATA" && sha256sum --check) <<'SUMS'
94a04d34e97a60d9fca4c4f213057b76e79598e167247c100a4180bf8b7fffca  monaco.zip
51edb9702aef248f3e067ce9f11333524631a806f8588c7cdaa4a8a120acd5f2  toronto.zip
SUMS

cargo build --release -p itinera-cli
for city in monaco toronto; do
    "$target/release/itinera" import \
        --input "$ITINERA_TRANSIT_PROOF_DATA/$city.osm.pbf" \
        --output "$ITINERA_TRANSIT_PROOF_DATA/$city.graph.bin"
done

cargo test --release -p itinera-transit --lib -- --ignored
cargo bench -p itinera-transit --bench plan

feeds=$(mktemp -d)
cp "$ITINERA_TRANSIT_PROOF_DATA/toronto.zip" "$feeds/"
"$target/release/itinera" serve --bind "$bind" \
    --graph "$ITINERA_TRANSIT_PROOF_DATA/toronto.graph.bin" --gtfs "$feeds" &
server=$!
trap 'kill "$server"; rm -r "$feeds"' EXIT
until curl -fsS "http://$bind/transit/feeds" 2>/dev/null; do
    kill -0 "$server"
    sleep 1
done
echo
plan() {
    curl -fsS "http://$bind/transit/plan?from=43.6453,-79.3806&to=43.7615,-79.4111&$1" >/dev/null
}
wait_for_load_error() {
    until curl -fsS "http://$bind/transit/feeds" | grep -q "\"load_error\":$1"; do sleep 1; done
}
plan departure=2026-12-22T08:30
plan "departure=2026-12-22T08:30&window_minutes=120"
plan arrival=2026-12-22T08:30
head -c 1000000 "$ITINERA_TRANSIT_PROOF_DATA/toronto.zip" >"$feeds/toronto.part"
mv "$feeds/toronto.part" "$feeds/toronto.zip"
wait_for_load_error '"'
plan arrival=2026-12-22T08:30
cp "$ITINERA_TRANSIT_PROOF_DATA/toronto.zip" "$feeds/toronto.part"
mv "$feeds/toronto.part" "$feeds/toronto.zip"
wait_for_load_error null
plan arrival=2026-12-22T08:30
peak_kb=$(awk '/^VmHWM:/ {print $2}' "/proc/$server/status")
echo "server with the toronto graph and a replaced feed, peak memory $((peak_kb / 1024)) MB"
test "$peak_kb" -lt 1048576
