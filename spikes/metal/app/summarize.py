import re,sys
keys=[("fps",r"fps ([\d.]+)"),("p99",r"p99 ([\d.]+)"),("main%",r"main-thread CPU ([\d.]+)"),("proc%",r"process CPU ([\d.]+)"),("writer%",r"writer CPU ([\d.]+)"),("render%",r"render-side CPU ([\d.]+)"),("blitGPU",r"blit GPU ms ([\d.]+)"),("rendGPU",r"render GPU ms ([\d.]+)"),("Mpx",r"damage Mpx/tick ([\d.]+)"),("hold",r"lock hold ms mean ([\d.]+)"),("holdmax",r"lock hold ms mean [\d.]+ max ([\d.]+)"),("wwait",r"writer lock wait max ms ([\d.]+)"),("MB",r"footprint MB ([\d.]+)"),("torn",r"(verified \d+ torn \d+)")]
for f in sys.argv[1:]:
    print("==",f)
    for line in open(f):
        if "|" not in line: 
            if "screen" in line or "wrapped" in line or "probe" in line or "device=" in line: print(line.strip()[-160:])
            continue
        line=line[line.find(next(x for x in ["a-small","b-window","c-scroll","RACE"] if x in line)):]
        label=line.split(" | ")[0]
        vals=[]
        for k,r in keys:
            m=re.search(r,line); vals.append(f"{k}={m.group(1)}" if m else "")
        print(f"{label:48s}", " ".join(v for v in vals if v))
