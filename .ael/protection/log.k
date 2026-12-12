# How a replica's log protects its records: checksummed or signed, per
# namespace (oleaph #185).

import ael
import ael.impl
import ael.ref

ael.Config(ref.component("meta"), "namespace_protection") {
    title = "Log protection of a namespace"
    statement = "How the replicas of one namespace protect the records of their logs: `checksummed` (a CRC-32C per record) or `signed` (also a hash chain, and a signature per synced batch)."
    description = "An operator sets it with the console command `protection <namespace> checksummed|signed`; the meta shard records `signed/<namespace>`, and each node applies it to its replicas with the durability. It applies to CFT namespaces only: a BFT namespace is always `signed`."
    set_at = "dynamic"
    values = ["checksummed", "signed"]
    default = "checksummed"
}

ael.Decision("cft_logs_checksummed_by_default") {
    title = "CFT logs are checksummed unless their namespace asks for signatures"
    statement = "A CFT replica opens its log keyed, writes checksummed records until its namespace is set to `signed`, and switches segment by segment. A BFT namespace always reports `signed`, and an operator record cannot change that."
    rationale = "The replicas of a CFT shard are all run by one operator, so a signature per batch proves nothing to an outsider while it costs every synced batch on a write path that aims at Redis-class latency. A namespace that wants tamper evidence of its log can still ask for it. BFT replicas are run by independent operators, who must not be able to rewrite what they logged (decided 2026-12-11, oleaph #185)."
    rejected_alternatives = {
        sign_every_cft_log = "What the CFT replica did before #185: every synced batch paid for a signature, on shards whose replicas one operator runs anyway."
    }
    motivated_by = [ref.invariant("bft_namespaces_sign")]
    governs = [
        ref.component("meta").config("namespace_protection"),
        ref.component("wal"),
        ref.component("raft"),
        ref.component("node"),
    ]
}

ael.Invariant("bft_namespaces_sign") {
    category = "security"
    title = "A BFT namespace's protection is always signed"
    statement = "The registry reports `signed` for every BFT namespace, whatever records say, and refuses to read a `signed/<namespace>` record that names a BFT namespace."
    scope = [ref.component("meta")]
}

ael.Invariant("protection_changes_by_segment") {
    category = "safety"
    title = "A log changes protection only at a segment boundary"
    statement = "Only a log opened keyed changes its protection, and it does so by syncing what it holds and starting a new segment; signed stretches chain across the checksummed ones between them, and a log opened with another protection than it was written with is refused."
    scope = [ref.component("wal")]
}

ael.Operation(ref.component("meta"), "protection") {
    title = "Protection of a namespace"
    statement = "The protection the replicas of a namespace use for their logs."
    post = ["`signed` for a BFT namespace", "`signed` for a CFT namespace with a `signed/<namespace>` record", "`checksummed` otherwise"]
    preserves = [ref.invariant("bft_namespaces_sign")]
}

ael.Operation(ref.component("wal"), "protect") {
    title = "Change the protection of a log"
    statement = "Protects the records appended from now on as asked, in a new segment when that is a change."
    pre = ["The log was opened with `Integrity::Keyed`, or with the protection asked for"]
    errors = {
        Fixed = "The log was opened checksummed or signed and asked for the other protection."
        Poisoned = "A write failed before, or the new segment could not be made."
    }
    preserves = [ref.invariant("protection_changes_by_segment")]
}

ael.Operation(ref.component("node"), "keep") {
    title = "Apply each namespace's durability and protection"
    statement = "Has every replica this node holds sync and protect its log as its namespace's records say; the meta shard's own replica always checksums."
}

impl.Bind(ref.component("meta").config("namespace_protection")) {
    code = [impl.symbol("Protection", file="crates/disk/wal/src/seal.rs")]
}

impl.Bind(ref.component("meta").operation("protection")) {
    code = [impl.symbol("Registry::protection", file="crates/meta/src/registry.rs")]
}

impl.Bind(ref.component("wal").operation("protect")) {
    code = [
        impl.symbol("Wal::protect", file="crates/disk/wal/src/log.rs"),
        impl.symbol("Integrity", file="crates/disk/wal/src/seal.rs"),
        impl.symbol("Options::default", file="crates/disk/wal/src/log.rs"),
    ]
}

impl.Bind(ref.component("node").operation("keep")) {
    code = [impl.symbol("keep", file="crates/node/src/namespace.rs")]
}

impl.Bind(ref.invariant("bft_namespaces_sign")) {
    verified_by = [impl.symbol("a_crash_fault_tolerant_namespace_signs_as_its_record_says", purpose="Covers the BFT case and the refused record at its end.")]
}

impl.Bind(ref.invariant("protection_changes_by_segment")) {
    verified_by = [
        impl.symbol("a_keyed_log_changes_its_protection_segment_by_segment"),
        impl.symbol("only_a_keyed_log_changes_its_protection"),
        impl.symbol("the_protection_must_match"),
        impl.symbol("a_keyed_replica_signs_its_journal_once_asked"),
    ]
}
