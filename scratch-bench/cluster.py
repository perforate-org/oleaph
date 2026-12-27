"""Four BFT members on four machines, with the bank app and one that burns fuel.

usage: cluster.py up <variant> [VAR=value ...] | down | cpu
HOSTS: the private addresses, by commas. ROOT: how to run a command on one, with {} for its
address ("ssh root@{}"), or empty when all of them are this machine's own (a trial).
BIN: the directory of the builds, on every machine.
"""
import os, shlex, subprocess as sp, sys, time
HOSTS = os.environ["HOSTS"].split(","); ROOT = os.environ.get("ROOT", "ssh root@{}"); W = os.environ.get("W", "/root/w")
HERE = os.path.dirname(os.path.abspath(__file__)); BIN = os.environ.get("BIN", "/root/bins")

def on(i, command, check=True):
    head = shlex.split(ROOT.format(HOSTS[i])) if ROOT else ["bash", "-c"]
    r = sp.run([*head, command], capture_output=True, text=True, timeout=120)
    if check and r.returncode: raise SystemExit(f"{HOSTS[i]}: {command[:200]}\n{r.stdout}{r.stderr}")
    return r.stdout.strip()

def here(*command, check=True):
    r = sp.run(command, capture_output=True, text=True, timeout=300)
    if check and r.returncode: raise SystemExit(f"{command}\n{r.stdout}{r.stderr}")
    return r.stdout.strip()

def down():
    for i in range(len(HOSTS)):
        on(i, f"[ -f {W}/n{i+1}/pids ] && kill -9 $(cat {W}/n{i+1}/pids) 2>/dev/null; sleep .3; cp {W}/n{i+1}/log /tmp/led/nlog{i+1} 2>/dev/null; rm -rf {W}/n{i+1}", False)
    here("bash", "-c", f"[ -f {W}/client/pids ] && kill -9 $(cat {W}/client/pids) 2>/dev/null; rm -rf {W}/client", check=False)

def up(variant, environment):
    down(); b = f"{BIN}/{variant}"; c = f"{W}/client"; os.makedirs(c)
    key = here(b, "key", c); controller = here(b, "key", c, "--caller")
    members, keys = [], []
    for i, host in enumerate(HOSTS):
        d = f"{W}/n{i+1}"
        keys.append(on(i, f"mkdir -p {d} && {b} key {d}"))
        members.append(f"member {i+1} {host}:{7001+i} {keys[i]} {on(i, f'{b} key {d} --vote 40')} op{i+1}")
    charter = "\n".join(["shard 40", "namespace 7 ledger", *members, f"controller {controller}"]) + "\n"
    open(f"{c}/charter", "w").write(charter)
    for i, host in enumerate(HOSTS):
        d = f"{W}/n{i+1}"; found = "--found" if i == 0 else ""
        on(i, f"""cat > {d}/charter <<'END'
{charter}END
mkfifo {d}/in; setsid nohup sleep 100000 > {d}/in 2>/dev/null < /dev/null & echo $! >> {d}/pids
setsid nohup env {' '.join(environment)} {b} run --id {i+1} --dir {d} --listen {host}:{7001+i} --client {key} --bft {d}/charter --http {host}:{9001+i} {found} < {d}/in > {d}/log 2>&1 & echo $! | tee {d}/node >> {d}/pids
sleep .2""")
    time.sleep(3)
    for i in range(1, len(HOSTS)):
        on(0, f"echo 'add {i+1} {HOSTS[i]}:{7001+i} {keys[i]}' > {W}/n1/in"); time.sleep(.5)
    time.sleep(3)
    pids = open(f"{c}/pids", "w")
    def keep(*command, log):
        p = sp.Popen(command, stdout=open(f"{c}/{log}", "w"), stderr=sp.STDOUT, stdin=sp.DEVNULL, start_new_session=True); pids.write(f"{p.pid}\n"); pids.flush()
    keep("node", f"{HERE}/proxy.mjs", log="proxy")
    for app, wasm in (("bank", "bank.wasm"),):
        for attempt in range(10):
            r = sp.run([b, "apps", "--dir", c, "--charter", f"{c}/charter", "--namespace", "ledger", "install", app, f"{HERE}/{wasm}"], capture_output=True, text=True, timeout=120)
            if r.returncode == 0: break
            time.sleep(3)
        else: raise SystemExit(f"install {app}: {r.stdout}{r.stderr}")
    here("node", f"{HERE}/fund.mjs", "2000")
    keep(b, "redis", "--dir", c, "--charter", f"{c}/charter", "--namespace", "ledger", "--listen", "127.0.0.1:6400", log="gateway")
    for _ in range(60):
        if "OK" in here("redis-cli", "-p", "6400", "SET", "warm", "up", check=False): break
        time.sleep(1)
    else: raise SystemExit("gateway: " + open(f"{c}/gateway").read()[-500:])
    print("up", variant, *environment, flush=True)

def cpu():
    """Ticks (10 ms) the four nodes used so far."""
    print(sum(int(on(i, f"awk '{{print $14+$15}}' /proc/$(cat {W}/n{i+1}/node)/stat")) for i in range(len(HOSTS))))

what, *rest = sys.argv[1:]
if what == "up": up(rest[0], rest[1:])
elif what == "down": down()
elif what == "cpu": cpu()
