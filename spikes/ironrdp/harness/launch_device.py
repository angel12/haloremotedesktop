# Launch the harness on device with HALO_RDP_* from the env file; never prints values.
import json, os, subprocess, sys
env = {}
for line in open(os.path.expanduser("~/.config/halo-spikes/.env")):
    line = line.strip()
    if line.startswith("HALO_RDP_") and "=" in line:
        k, v = line.split("=", 1)
        env[k] = v.strip().strip('"').strip("'")
env["HALO_SPIKE_AUTOCONNECT"] = "1"
env["HALO_SPIKE_SECONDS"] = sys.argv[1]
env["HALO_SPIKE_SCENARIO"] = sys.argv[2] if len(sys.argv) > 2 else ""
if len(sys.argv) > 3:
    env["RDPSPIKE_CODECS"] = sys.argv[3]
cmd = ["xcrun", "devicectl", "device", "process", "launch", "--device", "00008150-001E603201C1401C",
       "--terminate-existing", "--console", "--environment-variables", json.dumps(env), "com.example.halo.spike.rdp"]
secrets = [v for k, v in env.items() if k in ("HALO_RDP_PASSWORD", "HALO_RDP_USER", "HALO_RDP_HOST", "HALO_RDP_DOMAIN") and v]
p = subprocess.Popen(cmd, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
for out in p.stdout:
    for s in secrets:
        out = out.replace(s, "<redacted>")
    sys.stdout.write(out); sys.stdout.flush()
p.wait()
