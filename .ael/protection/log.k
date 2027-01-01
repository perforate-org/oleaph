# How a replica's log protects its records: checksummed or signed, per
# space (oleaph #185).

import ael
import ael.impl
import ael.ref

ael.Config(ref.component("meta"), "space_protection") {
    title = "Log protection of a space"
    statement = "How the replicas of one space protect the records of their logs: `checksummed` (a CRC-32C per record) or `signed` (also a hash chain, and a signature per synced batch by the replica's composite of ML-DSA-65 and Ed25519)."
    description = "An operator sets it with the console command `protection <space> checksummed|signed`; the meta shard records `signed/<space>` of a space that signs, and each node applies it to its replicas with the durability. It applies to CFT spaces only: a BFT space is always `signed`."
    set_at = "dynamic"
    values = ["checksummed", "signed"]
    default = "checksummed"
}

ael.Decision("cft_logs_checksummed_by_default") {
    title = "CFT logs are checksummed unless their space asks for signatures"
    statement = "A CFT replica opens its log keyed, writes checksummed records until its space is set to `signed`, and switches segment by segment. A BFT space always reports `signed`, and an operator record cannot change that."
    description = "For a BFT space, `signed` means that its members sign what they vote for: blocks, votes and checkpoints carry the committee's signatures. A BFT replica's own journal is opened checksummed, as `oleaph_wal::Options::default()` gives it, and recovery reads it back without checking a signature: the operator of a replica holds the key it would sign with, so a hash chain under that key proves nothing to the other members, and a journal changed on disk makes at most that one replica faulty, which consensus tolerates. A checkpoint's state is checked against its certificate's root when it is loaded."
    rationale = "The replicas of a CFT shard are all run by one operator, so a signature per batch proves nothing to an outsider while it costs every synced batch on a write path that aims at Redis-class latency. A space that wants tamper evidence of its log can still ask for it. BFT replicas are run by independent operators, who must not be able to rewrite what they logged (decided 2026-12-11, oleaph #185)."
    rejected_alternatives = {
        sign_every_cft_log = "What the CFT replica did before #185: every synced batch paid for a signature, on shards whose replicas one operator runs anyway."
    }
    motivated_by = [ref.invariant("bft_spaces_sign")]
    governs = [
        ref.component("meta").config("space_protection"),
        ref.component("wal"),
        ref.component("raft"),
        ref.component("node"),
        ref.component("bft"),
    ]
}

ael.Decision("cft_signed_logs_post_quantum") {
    title = "A signed CFT log signs with the composite"
    statement = "A CFT replica's keyed log holds one WAL key, the composite of ML-DSA-65 and Ed25519, and signs with it alone."
    rationale = "A log signed for tamper evidence should stay evidence once a quantum computer can forge Ed25519, and NIST takes Ed25519 out of use after 2027. A space could choose Ed25519 alone until 2027-01-01 (`signed-ed25519`, decided 2026-12-15), as the composite costs about a millisecond a synced batch against a tenth of one (crates/storage/benches/commit.rs, 2026-12-15). That choice is gone: a space whose writes cannot wait for the signature leaves its log checksummed, the default."
    rejected_alternatives = {
        ed25519_only = "What the WAL key was at first: forgeable by a quantum computer."
        ed25519_by_choice = "Faster, but evidence that is soon worth nothing, and a second key for every log to hold and check against."
    }
    governs = [
        ref.component("meta").config("space_protection"),
        ref.component("wal"),
        ref.component("raft"),
    ]
}

ael.Invariant("bft_spaces_sign") {
    category = "security"
    title = "A BFT space's protection is always signed"
    statement = "The registry reports `signed` for every BFT space, whatever records say, and refuses to read a `signed/<space>` record that names a BFT space."
    scope = [ref.component("meta")]
}

ael.Invariant("protection_changes_by_segment") {
    category = "safety"
    title = "A log changes protection only at a segment boundary"
    statement = "Only a log opened keyed changes its protection, and it does so by syncing what it holds and starting a new segment; signed stretches chain across the checksummed ones between them, and a log opened with another protection than it was written with is refused."
    scope = [ref.component("wal")]
}

ael.Operation(ref.component("meta"), "protection") {
    title = "Protection of a space"
    statement = "The protection the replicas of a space use for their logs."
    post = ["`signed` for a BFT space", "`signed` for a CFT space with a `signed/<space>` record", "`checksummed` otherwise"]
    preserves = [ref.invariant("bft_spaces_sign")]
}

ael.Operation(ref.component("wal"), "protect") {
    title = "Change the protection of a log"
    statement = "Protects the records appended from now on as asked, in a new segment when that is a change."
    pre = ["The log was opened with `Integrity::Keyed`, or with the protection asked for"]
    errors = {
        Fixed = "The log was opened checksummed, or signed by one key, and asked for another protection."
        Poisoned = "A write failed before, or the new segment could not be made."
    }
    preserves = [ref.invariant("protection_changes_by_segment")]
}

ael.Operation(ref.component("node"), "open_bft_journal") {
    title = "Open a BFT replica's journal"
    statement = "Opens the journal of a BFT replica checksummed, with the states of checkpoints written behind its decisions."
}

ael.Operation(ref.component("node"), "keep") {
    title = "Apply each space's durability and protection"
    statement = "Has every replica this node holds sync and protect its log as its space's records say; the meta shard's own replica always checksums."
}

impl.Bind(ref.component("meta").config("space_protection")) {
    code = [impl.symbol("Protection", file="crates/disk/wal/src/seal.rs")]
}

impl.Bind(ref.component("meta").operation("protection")) {
    code = [
        impl.symbol("Registry::protection", file="crates/meta/src/registry.rs"),
        impl.label("bft-spaces-sign", purpose="The body: a BFT space is signed whatever records say."),
    ]
}

impl.Bind(ref.component("wal").operation("protect")) {
    code = [
        impl.symbol("Wal::protect", file="crates/disk/wal/src/log.rs"),
        impl.symbol("Integrity", file="crates/disk/wal/src/seal.rs"),
        impl.symbol("Options::default", file="crates/disk/wal/src/log.rs"),
        impl.label("wal-default-protection", purpose="The body: a log is checksummed unless asked otherwise."),
    ]
}

impl.Bind(ref.component("node").operation("open_bft_journal")) {
    code = [impl.label("bft-journal-checksummed", purpose="The options the journal is opened with.")]
}

impl.Bind(ref.component("node").operation("keep")) {
    code = [impl.symbol("keep", file="crates/node/src/chores/balance/space.rs")]
}

impl.Bind(ref.invariant("bft_spaces_sign")) {
    verified_by = [impl.symbol("a_crash_fault_tolerant_space_signs_as_its_record_says", purpose="Covers the BFT case and the refused record at its end.")]
}

impl.Bind(ref.invariant("protection_changes_by_segment")) {
    verified_by = [
        impl.symbol("a_keyed_log_changes_its_protection_segment_by_segment"),
        impl.symbol("only_a_keyed_log_changes_its_protection"),
        impl.symbol("the_protection_must_match"),
        impl.symbol("a_keyed_replica_signs_its_journal_once_asked"),
    ]
}
