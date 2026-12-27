"""probe.py <pid>: what a node and its machine used so far, as JSON."""
import glob, json, os, re, sys, time
pid = sys.argv[1]; threads = {}
for path in glob.glob(f"/proc/{pid}/task/*/stat"):
    try: s = open(path).read()
    except OSError: continue
    name = re.sub(r"[-\d]+$", "", s[s.index("(") + 1:s.rindex(")")]); f = s[s.rindex(")") + 2:].split()
    threads[name] = threads.get(name, 0) + int(f[11]) + int(f[12])
cpu = [int(x) for x in open("/proc/stat").readline().split()[1:9]]
net = [sum(int(l.split(":")[1].split()[k]) for l in open("/proc/net/dev") if ":" in l and l.split(":")[0].strip() != "lo") for k in (0, 1, 8, 9)]
disk = [0, 0, 0]
for l in open("/proc/diskstats"):
    f = l.split()
    if re.fullmatch(r"sd[a-z]|vd[a-z]|nvme\d+n\d+", f[2]): disk = [disk[0] + int(f[7]), disk[1] + int(f[9]) * 512, disk[2] + int(f[12])]
print(json.dumps(dict(t=time.time(), threads=threads, cpu=cpu, net=net, disk=disk)))
