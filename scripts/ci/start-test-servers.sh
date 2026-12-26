#!/bin/bash
# The simulator and the Mac share these loopback servers. Gitea uses the PID
# file to stop only this job's processes on its persistent runner.
set -euo pipefail
mkdir -p build
: > build/test-servers.pids

start_server() {
  : > "build/$1.log"
  nohup "target/debug/$1" --port "$2" >> "build/$1.log" 2>&1 &
  echo "$! target/debug/$1" >> build/test-servers.pids
}
start_server test-sshd 2222
start_server test-vncd 5959
start_server test-rdpd 3390
start_server test-pved 8007
start_server test-kvmd 8443

# A previous job's server could still be answering on a port. Require each
# new process to announce that it bound its own listeners.
for _ in {1..40}; do
  ready=true
  while read -r pid binary; do
    name=${binary##*/}
    kill -0 "$pid" 2>/dev/null || { cat "build/$name.log"; exit 1; }
    grep -Fq "$name listening" "build/$name.log" || ready=false
  done < build/test-servers.pids
  # Avoid the ports that rotate certificates or switch video signals.
  if "$ready"; then
    for port in 2222 5959 5960 3390 3391 8007 8008 8444; do
      nc -z 127.0.0.1 "$port" || ready=false
    done
    if "$ready"; then exit 0; fi
  fi
  sleep 0.5
done
cat build/test-sshd.log build/test-vncd.log build/test-rdpd.log build/test-pved.log build/test-kvmd.log
exit 1
