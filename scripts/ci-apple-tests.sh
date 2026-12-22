#!/bin/bash
# Runs one CI runner's Apple test phases (SUITE, from scripts/ci_changes.py) in order
# against prebuilt bundles in build/. HALO_SIM is the booted simulator's destination.
# A failed phase doesn't stop the next one; the script fails if any did.
set -euo pipefail

server=
start_account_server() {
  # Account flows change the seeded users, so each phase gets a new server and data folder.
  if [[ -n "$server" ]]; then
    kill "$server" 2>/dev/null || true
    wait "$server" 2>/dev/null || true
  fi
  local log="build/test-halo-server-$1.log"
  nohup build/servers/test-halo-server > "$log" 2>&1 &
  server=$!
  for _ in $(seq 1 90); do
    kill -0 "$server" 2>/dev/null || break
    # Its own log, not the port: another process there would look like a fresh server.
    if grep -q "test-halo-server listening" "$log"; then return 0; fi
    sleep 1
  done
  cat "$log"
  return 1
}

# Streams the app's debug log from every simulator that boots.
stream_logs() {
  local seen=" " set udid devices sim
  while true; do
    for set in default testing; do
      if [[ "$set" == default ]]; then sim=(xcrun simctl); else sim=(xcrun simctl --set testing); fi
      # The testing device set may be absent on a single-simulator runner.
      devices=$("${sim[@]}" list devices booted -j 2>/dev/null) || continue
      [[ -n "$devices" ]] || continue
      for udid in $(python3 -c '
import json, sys
for devs in json.load(sys.stdin)["devices"].values():
    for d in devs: print(d["udid"])' <<< "$devices"); do
        case "$seen" in *" $udid "*) continue ;; esac
        seen="$seen$udid "
        echo "streaming Halo's log from $set simulator $udid"
        "${sim[@]}" spawn "$udid" log stream --style compact --level debug \
          --predicate 'subsystem == "com.spencermcguire.halord"' > "build/sim-$udid.log" 2>&1 &
      done
    done
    sleep 2
  done
}

# bundle, destination, result name, then xcodebuild arguments
run_tests() {
  xcodebuild test-without-building -xctestrun "build/$1.xctestrun" -destination "$2" \
    -resultBundlePath "build/$3.xcresult" "${@:4}"
}

run_phase() {
  local name=$1 account=$2 filters
  read -ra filters <<< "$3"
  if [[ "$account" == true ]]; then start_account_server "$name" || return 1; fi
  case "$name" in
    unit)
      # Both platforms report, even when the first fails.
      local failed=0
      run_tests macos platform=macOS unit-macos "${filters[@]}" || failed=1
      run_tests ios "$HALO_SIM" unit-ios "${filters[@]}" || failed=1
      return "$failed"
      ;;
    mac-ui)
      run_tests macos platform=macOS mac-ui "${filters[@]}"
      ;;
    *)
      local policy=(-default-test-execution-time-allowance 300 -maximum-test-execution-time-allowance 600
        -retry-tests-on-failure -test-iterations 2)
      # Multi-device account flows wait for fresh sign-in codes and cannot
      # retry against the same mutated accounts.
      if [[ "$account" == true ]]; then
        policy=(-default-test-execution-time-allowance 900 -maximum-test-execution-time-allowance 900)
      fi
      run_tests ios "$HALO_SIM" "ui-$name" "${filters[@]}" -test-timeouts-enabled YES \
        "${policy[@]}" -collect-test-diagnostics never
      ;;
  esac
}

phases=$(python3 -c '
import json, os
for p in json.loads(os.environ["SUITE"])["phases"]:
    print(p["name"], str(p["server"]).lower(), p["filters"], sep="\t")')
[[ -n "$phases" ]] || { echo "no phases in SUITE" >&2; exit 1; }

watcher=
if [[ -n "${HALO_SIM:-}" ]]; then
  stream_logs &
  watcher=$!
fi
trap 'kill $watcher $server 2>/dev/null || true' EXIT

failed=()
# The list is on fd 3, so nothing a phase runs can swallow it from stdin.
while IFS=$'\t' read -r name account filters <&3; do
  echo "=== $name"
  run_phase "$name" "$account" "$filters" || failed+=("$name")
done 3<<< "$phases"
if (( ${#failed[@]} )); then
  echo "failed: ${failed[*]}"
  exit 1
fi
