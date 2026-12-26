#!/bin/bash
# Each watcher owns only the log streams it launched. A simulator can quit
# early, so consult the live job table instead of keeping stale PIDs.
set -eu
stop_streams() {
  local pid
  for pid in $(jobs -pr); do
    kill "$pid" 2>/dev/null || true
  done
  wait
}
trap stop_streams EXIT
trap 'exit 0' TERM INT
seen=" "
while true; do
  for set in default testing; do
    if [ "$set" = default ]; then sim=(xcrun simctl); else sim=(xcrun simctl --set testing); fi
    for udid in $("${sim[@]}" list devices booted -j 2>/dev/null | python3 -c '
import json, sys
for devs in json.load(sys.stdin)["devices"].values():
  for d in devs: print(d["udid"])'); do
      case "$seen" in *" $udid "*) continue ;; esac
      seen="$seen$udid "
      echo "streaming Halo's log from $set simulator $udid"
      "${sim[@]}" spawn "$udid" log stream --style compact --level debug \
        --predicate 'subsystem == "com.spencermcguire.halord"' > "build/sim-$udid.log" 2>&1 &
    done
  done
  sleep 2
done
