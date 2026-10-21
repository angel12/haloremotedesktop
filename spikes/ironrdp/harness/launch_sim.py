# Launch the harness in the simulator with HALO_RDP_* via SIMCTL_CHILD_*; never prints values.
import os, subprocess, sys
env = dict(os.environ)
secrets = []
for line in open(os.path.expanduser("~/.config/halo-spikes/.env")):
    line = line.strip()
    if line.startswith("HALO_RDP_") and "=" in line:
        k, v = line.split("=", 1)
        v = v.strip().strip('"').strip("'")
        env["SIMCTL_CHILD_" + k] = v
        if k != "HALO_RDP_PORT" and v: secrets.append(v)
env["SIMCTL_CHILD_HALO_SPIKE_AUTOCONNECT"] = "1"
env["SIMCTL_CHILD_HALO_SPIKE_SECONDS"] = sys.argv[1]
env["SIMCTL_CHILD_HALO_SPIKE_SCENARIO"] = sys.argv[2] if len(sys.argv) > 2 else ""
cmd = ["xcrun", "simctl", "launch", "--console-pty", "--terminate-running-process", "34A9C896-FCEC-4ED3-AEF4-6F4ABE5A9815", "com.example.halo.spike.rdp"]
p = subprocess.Popen(cmd, env=env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
for out in p.stdout:
    for s in secrets: out = out.replace(s, "<redacted>")
    sys.stdout.write(out); sys.stdout.flush()
p.wait()
