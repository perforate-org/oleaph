"""prof.py: of `perf script` on stdin, what each kind of thread is busy with."""
import collections, re, sys
def nice(s):
    s = re.sub(r"\+0x[0-9a-f]+$", "", s)
    if s.startswith("_ZN"):
        out, k = [], 3
        while k < len(s) and s[k].isdigit():
            m = re.match(r"\d+", s[k:]); n = int(m[0]); k += len(m[0]); out.append(s[k:k + n]); k += n
        s = "::".join(out[:-1] if out and re.fullmatch("h[0-9a-f]{16}", out[-1]) else out)
    elif s.startswith("_R"): s = "::".join(x for x in re.findall(r"\d+_?([A-Za-z][A-Za-z0-9_]{2,})", s))
    return s[-70:]
KINDS = [("ml-dsa", "libcrux|ml_dsa"), ("ed25519/sha2", "dalek|sha2|sha512"), ("blake3", "blake3"), ("tls", "rustls|ring|aws_lc"), ("quic", "quinn"), ("http", "hyper|oleaph_http"), ("wasm", "wasmtime|cranelift"), ("journal", "Journal|journal|3Wal|oleaph_wal"), ("tree", "merkle|Merkle"), ("ledger", "[Ll]edger"), ("dag", "3dag|dag::"), ("storage", "oleaph_storage"), ("tokio", "tokio")]
name, frames, stacks = None, [], []
def end():
    if name is not None: stacks.append((re.sub(r"[-\d]+$", "", name), list(frames)))
for line in sys.stdin:
    if not line.strip(): end(); name = None; frames = []
    elif not line[0].isspace(): name = line.strip()
    elif name is None: name = line.strip()
    else: frames.append(" ".join(line.split()[1:]))
end(); tot = max(1, len(stacks)); by = collections.defaultdict(list)
for t, f in stacks: by[t].append(f)
print("   samples", tot)
for t, fs in sorted(by.items(), key=lambda x: -len(x[1]))[:6]:
    kinds, own, within = collections.Counter(), collections.Counter(), collections.Counter()
    for f in fs:
        own[nice(f[0]) if f else "?"] += 1
        for k, p in KINDS:
            if any(re.search(p, x) for x in f): kinds[k] += 1; break
        else: kinds["other"] += 1
        for x in {nice(x) for x in f if "oleaph" in x}: within[x] += 1
    pc = lambda c, n: ", ".join(f"{k} {100 * v / tot:.1f}" for k, v in c.most_common(n))
    print(f"   == {t} {100 * len(fs) / tot:.1f}%\n      kinds: {pc(kinds, 14)}\n      own: {pc(own, 14)}\n      within: {pc(within, 22)}")
