"""sweep.py <build> <label> <step> ...: a new cluster, then each step on it.

A step is <connections>:<requests> of signed requests, which sign.mjs signs beforehand and `fire` sends,
or set<connections>:<requests> of unsigned writes through the gateway. An @ after it takes a profile of the second node.
"""
import json, os, subprocess as sp, sys, time
HERE = os.path.dirname(os.path.abspath(__file__)); HOSTS = os.environ["HOSTS"].split(","); ROOT = os.environ.get("ROOT", "ssh root@{}"); W = os.environ.get("W", "/root/w")
build, label, *steps = sys.argv[1:]
def start(i, command):
    head = ROOT.format(HOSTS[i]).split() if ROOT else ["bash", "-c"]
    return sp.Popen([*head, command], stdout=sp.PIPE, stderr=sp.DEVNULL, text=True)
def probes():
    ps = [start(i, f"python3 {W}/probe.py $(cat {W}/n{i+1}/node)") for i in range(len(HOSTS))]
    here = [int(x) for x in open("/proc/stat").readline().split()[1:9]]
    return [json.loads(p.communicate(timeout=60)[0]) for p in ps], here
def busy(a, b): d = [y - x for x, y in zip(a, b)]; return 100 * (1 - (d[3] + d[4]) / max(1, sum(d))), 100 * d[7] / max(1, sum(d))
def show(a, b, done):
    for i, (x, y) in enumerate(zip(a[0], b[0])):
        s = y["t"] - x["t"]; th = sorted(((y["threads"][k] - x["threads"].get(k, 0)) / s, k) for k in y["threads"])[::-1][:7]
        u, steal = busy(x["cpu"], y["cpu"]); n = [q - p for p, q in zip(x["net"], y["net"])]; d = [q - p for p, q in zip(x["disk"], y["disk"])]
        print(f"   n{i+1} {s:.1f}s machine {u:.0f}% (steal {steal:.1f}) | " + " ".join(f"{k} {v:.0f}%" for v, k in th if v >= 1) + f" | in {n[0]/s/1e6:.1f} out {n[2]/s/1e6:.1f} MB/s {n[3]/s/1e3:.1f}k pkt/s | disk {d[1]/s/1e6:.1f} MB/s {d[0]/s:.0f} w/s busy {d[2]/s/10:.0f}%")
    cores = os.cpu_count(); used = sum(sum(y["threads"].values()) - sum(x["threads"].get(k, 0) for k in y["threads"]) for x, y in zip(a[0], b[0]))
    print(f"   client {busy(a[1], b[1])[0]:.0f}% of {cores} cores | nodes' cpu a request {used * 10000 / max(1, done):.0f} us", flush=True)
sp.run(["python3", f"{HERE}/cluster.py", "up", build], check=True, stdout=sp.DEVNULL)
try:
    for i, h in enumerate(HOSTS):
        sp.run(["scp", "-q", f"{HERE}/probe.py", f"{HERE}/prof.py", f"root@{h}:{W}/"] if ROOT else ["cp", f"{HERE}/probe.py", f"{HERE}/prof.py", W], check=True)
    for step in steps:
        profile = step.endswith("@"); what, n = step.rstrip("@").split(":"); n = int(n)
        if what.startswith("set"):
            a = probes(); r = sp.run(["redis-benchmark", "-p", "6400", "-c", what[3:], "-n", str(n), "-r", "100000", "-t", "set", "--precision", "1"], capture_output=True, text=True, timeout=300).stdout.replace("\r", "\n")
            b = probes(); rows = r.split("\n"); rate = [x for x in rows if "requests per second" in x][-1].strip(); at = [k for k, x in enumerate(rows) if "latency summary" in x][-1]
            print(f"{label} | SET c{what[3:]} {rate} | avg min p50 p95 p99 max {' '.join(rows[at + 2].split())}"); show(a, b, n); continue
        env = {**os.environ, "OUT": "/tmp/reqs"}
        print("  ", sp.run([os.environ.get("NODE", "node"), f"{HERE}/sign.mjs", str(n), what, "4"], stdout=sp.PIPE, stderr=sp.STDOUT, text=True, env=env, timeout=140).stdout.strip()[-300:])
        a = probes()
        fire = sp.Popen([os.environ.get("FIRE", "/root/bins/fire"), "/tmp/reqs", what, "4"], stdout=sp.PIPE, stderr=sp.STDOUT, text=True)
        if profile:
            time.sleep(1); q = start(1, f"cd {W}; perf record -F 499 -e cpu-clock --call-graph dwarf,8192 -p $(cat n2/node) -o p.data -- sleep 2 >/dev/null 2>&1")
        said = fire.communicate(timeout=120)[0].strip(); b = probes(); print(f"{label} | {said}"); show(a, b, n)
        if profile:
            q.wait(); r = start(1, f"cd {W}; perf script -i p.data -F comm,ip,sym --no-inline 2>/dev/null | python3 prof.py; rm -f p.data"); print(r.communicate(timeout=600)[0], flush=True)
finally: sp.run(["python3", f"{HERE}/cluster.py", "down"])
