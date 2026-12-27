//! Trace validation: replays runs of the Quint model
//! `specs/registry/registry.qnt` against the global meta shard's
//! [`Registry`] and the ledgers of the shards that follow it, to find
//! where the model and the code part.
//!
//! A trace holds every state of one run of the model and, for each step,
//! the action taken and the choices it made. The replay is the
//! submitters, the operators and the network:
//!
//! - For `record`, it builds the [`Mutation`] the model recorded, signed
//!   by every principal the model's submitter had sign it (each faulty
//!   one, and each correct one that consented), in the domains the code's
//!   registry stands in then, and submits it to s0's ledger, which must
//!   record it as the model's next version.
//! - For `follow`, it proves the keys s0's ledger held at that version,
//!   certified by the committee the follower believes of s0, and hands
//!   the follower's ledger the [`Listed`] order: a ledger of the shard's
//!   whole namespace the first time, and the ledger of each new shard a
//!   split hands on ([`Ledger::born`]) after.
//! - `consent` is the model's ghost: the replay reads it only to know
//!   who signs.
//!
//! After every step it checks that s0's registry says what the model's
//! does (version, committees and epochs, mixes, feeds, names, regions, node
//! addresses, requirements and spans), that the followers' replicas hold
//! the spans the model's `held` does, and that each follows the version
//! the model's `followed` says and believes the committees and takes the
//! word of the namespaces and the imports of the operators the model's
//! `believed` lists.
//!
//! What it leaves out: the mutations the model refuses, which a trace
//! does not show (`tests/global.rs` checks the code's refusals), and how
//! s0's committees hand the attestation of its state on (`specs/attest`).
//!
//! The traces are `specs/registry/traces/*.itf.json`, or those in the
//! directory `OLEAPH_REGISTRY_TRACES` names; a trace's name starts with
//! the instance of the model it is a run of. `specs/registry/check.sh`
//! makes new ones.
#![expect(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    reason = "test code: a failure should panic with context"
)]

use std::collections::{BTreeMap, BTreeSet};
use std::num::{NonZeroU16, NonZeroUsize};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use oleaph_bft::dag::Applied as Said;
use oleaph_bft::{
    Change, Committee, Division, Domain, Epoch, Feed, Feeds, Height, Ledger, Milestone, Order,
    Setting, Settled, Succession, Terms, Time, Vouchers,
};
use oleaph_consensus::NodeId;
use oleaph_crypto::merkle::Digest;
use oleaph_crypto::{Principal, SigningKey};
use oleaph_itf::{Step, Term, Trace, traces};
use oleaph_meta::global::{
    AnchorCertificate, Capacity, Charter, CharterCertificate, Claim, ClaimCertificate, Declaration,
    DivisionCertificate, Feeding, FeedingCertificate, Lapses, Leave, LeaveCertificate, Listening,
    ListeningCertificate, Listings, Mutation, Named, Node, NodeCertificate, OperatorCertificate,
    Place, Region, RegionCertificate, Registry, Requirements, RequirementsCertificate, Share,
};
use oleaph_shard::{Applied, NamespaceId, Shard, ShardId, ShardState};
use oleaph_storage::{End, KvState, Outcome, Span, Version};

use self::fixture::{
    Operator, attested, change, heirs, key, listing, numbered, pledging, settle, signed, voted,
    voting,
};

#[path = "global/fixture.rs"]
mod fixture;

// --- The model's instance ---

/// A node of `module n4f1`: its name in the model, its id in the code,
/// its operator, and what the operator declares of it.
#[derive(Debug, Clone, Copy)]
struct Machine {
    name: &'static str,
    id: u64,
    operator: &'static str,
    datacenter: &'static str,
    cores: u16,
}

/// `Owner`, `Datacenter` and `Cores` of `module n4f1`; s0's first
/// committee, `First`, is nodes 1 to 4.
const MACHINES: [Machine; 5] = [
    Machine {
        name: "a1",
        id: 1,
        operator: "a",
        datacenter: "tokyo-1",
        cores: 8,
    },
    Machine {
        name: "b1",
        id: 2,
        operator: "b",
        datacenter: "tokyo-2",
        cores: 4,
    },
    Machine {
        name: "c1",
        id: 3,
        operator: "c",
        datacenter: "osaka-1",
        cores: 8,
    },
    Machine {
        name: "d1",
        id: 4,
        operator: "d",
        datacenter: "tokyo-1",
        cores: 8,
    },
    Machine {
        name: "a2",
        id: 5,
        operator: "a",
        datacenter: "osaka-2",
        cores: 8,
    },
];

/// The ids of s0's first committee.
const FIRST: [u64; 4] = [1, 2, 3, 4];

/// The operators, each with the seed of its key.
const OPERATORS: [(&str, u64); 4] = [("a", 101), ("b", 102), ("c", 103), ("d", 104)];

/// `Faulty`: the operator that signs anything, with its nodes.
const FAULTY: &str = "d";

/// `Namespaces`: the crash fault tolerant namespaces, each with its id
/// and operator, which the replay claims before the run starts.
const CLAIMED: [(&str, u32, &str); 2] = [("logs", 1, "b"), ("sink", 2, "d")];

/// The namespace a charter keeps, as the model names it, and its id.
const LEDGER: (&str, u32) = ("ledger", 10);

/// `End`: the bound past every key of a namespace.
const END: u64 = 3;

/// The ids the model's shards may have: s0, `MaxShards` chartered, and
/// two more that splits hand out.
const SHARDS: [u64; 4] = [0, 1, 2, 3];

fn machine(name: &str) -> Machine {
    MACHINES
        .into_iter()
        .find(|machine| machine.name == name)
        .unwrap_or_else(|| panic!("no node {name} in n4f1"))
}

fn node(id: NodeId) -> &'static str {
    MACHINES
        .into_iter()
        .find(|machine| machine.id == id.get())
        .unwrap_or_else(|| panic!("no node {id:?} in n4f1"))
        .name
}

fn operator(name: &str) -> Operator {
    let (_, seed) = OPERATORS
        .into_iter()
        .find(|(operator, _)| *operator == name)
        .unwrap_or_else(|| panic!("no operator {name} in n4f1"));
    Operator::new(seed)
}

fn principal(name: &str) -> Principal {
    operator(name).principal()
}

fn faulty(principal: &str) -> bool {
    principal == FAULTY
        || MACHINES
            .into_iter()
            .any(|machine| machine.name == principal && machine.operator == FAULTY)
}

/// Every principal: the nodes and the operators.
fn principals() -> impl Iterator<Item = &'static str> {
    MACHINES
        .into_iter()
        .map(|machine| machine.name)
        .chain(OPERATORS.into_iter().map(|(name, _)| name))
}

/// The id of the namespace the model names `name`.
fn namespace(name: &str) -> NamespaceId {
    CLAIMED
        .into_iter()
        .map(|(claimed, id, _)| (claimed, id))
        .chain([LEDGER])
        .find(|(known, _)| *known == name)
        .map_or_else(
            || panic!("no namespace {name} in n4f1"),
            |(_, id)| NamespaceId::new(id),
        )
}

/// The key the model's key `k` stands for: the empty key for the first,
/// and the number's digits for the rest, which sort as the numbers do.
fn key_at(k: u64) -> Vec<u8> {
    if k == 0 {
        Vec::new()
    } else {
        k.to_string().into_bytes()
    }
}

// --- The model's state ---

/// `Share`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Sharing {
    Any,
    Faults,
    Most(u16),
}

impl Sharing {
    fn read(term: Term<'_>) -> Self {
        let (tag, value) = term.variant().unwrap();
        match tag {
            "Any" => Self::Any,
            "Faults" => Self::Faults,
            "Most" => Self::Most(u16::try_from(value.nat().unwrap()).unwrap()),
            other => panic!("no share {other}"),
        }
    }

    const fn code(self) -> Share {
        match self {
            Self::Any => Share::Any,
            Self::Faults => Share::Faults,
            Self::Most(most) => Share::Most(NonZeroU16::new(most).unwrap()),
        }
    }
}

/// `Requirements`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Required {
    serial: u64,
    least: u16,
    share: Sharing,
}

impl Required {
    fn read(term: Term<'_>) -> Self {
        Self {
            serial: nat(term.field("serial").unwrap()),
            least: u16::try_from(nat(term.field("least").unwrap())).unwrap(),
            share: Sharing::read(term.field("share").unwrap()),
        }
    }
}

/// `Mutation`, as the model names it.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Proposed {
    Charter {
        shard: u64,
        members: BTreeSet<String>,
        name: String,
    },
    Change {
        shard: u64,
        epoch: u64,
        members: BTreeSet<String>,
        /// Those that lost their key, seated under the one they pledged.
        anew: BTreeSet<String>,
    },
    Mix {
        shard: u64,
        namespace: String,
    },
    Feed {
        shard: u64,
        fed: Fed,
    },
    Unfeed {
        shard: u64,
        namespace: String,
        operator: String,
    },
    Locate {
        operator: String,
        serial: u64,
    },
    Listen {
        node: String,
        serial: u64,
    },
    Require(Required),
    Split {
        shard: u64,
        epoch: u64,
        at: u64,
    },
    Anchor {
        shard: u64,
        height: u64,
    },
    Pledge {
        node: String,
        key: u64,
    },
}

impl Proposed {
    fn read(term: Term<'_>) -> Self {
        let (tag, value) = term.variant().unwrap();
        let field = |name: &str| value.field(name).unwrap();
        match tag {
            "Charter" => Self::Charter {
                shard: nat(field("shard")),
                members: texts(field("members")),
                name: text(field("name")),
            },
            "Change" => Self::Change {
                shard: nat(field("shard")),
                epoch: nat(field("epoch")),
                members: texts(field("members")),
                // Traces recorded before a member could lose its key name none.
                anew: value.field("anew").map(texts).unwrap_or_default(),
            },
            "Mix" => Self::Mix {
                shard: nat(field("shard")),
                namespace: text(field("namespace")),
            },
            "Feed" => Self::Feed {
                shard: nat(field("shard")),
                fed: Fed::read(value),
            },
            "Unfeed" => Self::Unfeed {
                shard: nat(field("shard")),
                namespace: text(field("namespace")),
                operator: text(field("operator")),
            },
            "Locate" => Self::Locate {
                operator: text(field("operator")),
                serial: nat(field("serial")),
            },
            "Listen" => Self::Listen {
                node: text(field("node")),
                serial: nat(field("serial")),
            },
            "Require" => Self::Require(Required::read(value)),
            "Split" => Self::Split {
                shard: nat(field("shard")),
                epoch: nat(field("gen")),
                at: nat(field("at")),
            },
            "Anchor" => Self::Anchor {
                shard: nat(field("shard")),
                height: nat(field("height")),
            },
            "Pledge" => Self::Pledge {
                node: text(field("node")),
                key: nat(field("key")),
            },
            other => panic!("no mutation {other}"),
        }
    }
}

/// A feed of a shard, as the model's `Registry` and `Feed` name it: the
/// namespace, its operator, and the key the span starts at.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Fed {
    namespace: String,
    operator: String,
    start: u64,
}

impl Fed {
    fn read(term: Term<'_>) -> Self {
        Self {
            namespace: text(term.field("namespace").unwrap()),
            operator: text(term.field("operator").unwrap()),
            start: nat(term.field("start").unwrap()),
        }
    }

    /// The code's feed: the operator's imports from the namespace into
    /// the keys from the start on.
    fn feed(&self) -> Feed {
        Feed::new(
            principal(&self.operator),
            namespace(&self.namespace),
            Span::new(key_at(self.start), End::Unbounded).unwrap(),
        )
    }

    /// The code's feeds of `fed`.
    fn all<'a>(fed: impl IntoIterator<Item = &'a Self>) -> Feeds {
        fed.into_iter().map(Self::feed).collect()
    }
}

/// `Held`: the span a replica holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Held {
    start: u64,
    end: u64,
    epoch: u64,
}

impl Held {
    fn read(term: Term<'_>) -> Self {
        Self {
            start: nat(term.field("start").unwrap()),
            end: nat(term.field("end").unwrap()),
            epoch: nat(term.field("gen").unwrap()),
        }
    }

    /// The shard `s` with this span of the namespace charters keep.
    fn shard(self, s: u64) -> Shard {
        let end = if self.end == END {
            End::Unbounded
        } else {
            End::Before(key_at(self.end))
        };
        Shard::new(
            namespace(LEDGER.0),
            ShardId::new(s),
            Span::new(key_at(self.start), end).unwrap(),
            oleaph_shard::Epoch::new(self.epoch),
        )
    }
}

/// `Registry`: what a version of the registry says, with each span as
/// `endOf` bounds it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Model {
    committees: BTreeMap<u64, BTreeSet<String>>,
    epochs: BTreeMap<u64, u64>,
    mixed: BTreeMap<u64, BTreeSet<String>>,
    feeds: BTreeMap<u64, BTreeSet<Fed>>,
    names: BTreeSet<String>,
    regions: BTreeMap<String, u64>,
    listens: BTreeMap<String, u64>,
    requirements: Required,
    spans: BTreeMap<u64, Held>,
    anchors: BTreeMap<u64, u64>,
    /// The key each node votes with where it is seated next, 0 for none.
    pledge: Option<BTreeMap<String, u64>>,
}

impl Model {
    fn read(term: Term<'_>) -> Self {
        let field = |name: &str| term.field(name).unwrap();
        let starts = nats(field("starts"));
        let gens = nats(field("gens"));
        let spaces: BTreeMap<u64, String> = field("spaces")
            .map()
            .unwrap()
            .map(|(s, name)| (nat(s), text(name)))
            .collect();
        let spans = spaces
            .iter()
            .map(|(s, name)| {
                let start = starts[s];
                let end = spaces
                    .iter()
                    .filter(|(t, other)| *other == name && starts[t] > start)
                    .map(|(t, _)| starts[t])
                    .min()
                    .unwrap_or(END);
                let epoch = gens[s];
                (*s, Held { start, end, epoch })
            })
            .collect();
        Self {
            committees: field("committees")
                .map()
                .unwrap()
                .map(|(s, members)| (nat(s), texts(members)))
                .collect(),
            epochs: nats(field("epochs")),
            mixed: field("mixed")
                .map()
                .unwrap()
                .map(|(s, namespaces)| (nat(s), texts(namespaces)))
                .collect(),
            // The fixed traces recorded before the model had feeds have
            // none, which is what they mean: no shard takes imports.
            feeds: term.field("feeds").map_or_else(
                |_| BTreeMap::new(),
                |feeds| {
                    feeds
                        .map()
                        .unwrap()
                        .map(|(s, fed)| (nat(s), fed.set().unwrap().map(Fed::read).collect()))
                        .collect()
                },
            ),
            names: texts(field("names")),
            regions: named_nats(field("regions")),
            listens: named_nats(field("listens")),
            requirements: Required::read(field("requirements")),
            spans,
            // The fixed traces recorded before the model had anchors
            // have none: no checkpoint is anchored.
            anchors: term.field("anchors").map_or_else(|_| BTreeMap::new(), nats),
            // Nor do those recorded before nodes pledged keys say any.
            pledge: term.field("pledge").ok().map(named_nats),
        }
    }
}

/// One state of a trace.
#[derive(Debug)]
struct State {
    /// `version`: how many mutations the log records.
    version: u64,
    /// The mutation that made the last version, if any did.
    last: Option<Proposed>,
    now: Model,
    consented: BTreeSet<(String, Proposed)>,
    followed: BTreeMap<u64, u64>,
    believed: BTreeMap<u64, Model>,
    /// The epoch of the committee of s0's that each shard believes. The
    /// fixed traces recorded before the model had them have none: there,
    /// each believes the one that decided s0 at the version it follows.
    trusted: Option<BTreeMap<u64, u64>>,
    /// s0's committee of each epoch.
    seats: BTreeMap<u64, BTreeSet<String>>,
    held: BTreeMap<u64, Held>,
}

impl State {
    fn read(step: Step<'_>) -> Self {
        let var = |name: &str| step.var(name).unwrap();
        let log: BTreeMap<u64, Proposed> = var("log")
            .map()
            .unwrap()
            .map(|(v, record)| (nat(v), Proposed::read(record.field("mutation").unwrap())))
            .collect();
        let version = u64::try_from(log.len()).unwrap();
        let now = var("history")
            .map()
            .unwrap()
            .find(|(v, _)| nat(*v) == version)
            .map(|(_, registry)| Model::read(registry))
            .unwrap();
        let seats = var("history").map().unwrap().map(|(_, registry)| {
            let of_meta = |field: &str| {
                let mut shards = registry.field(field).unwrap().map().unwrap();
                shards.find(|(s, _)| nat(*s) == 0).unwrap().1
            };
            (nat(of_meta("epochs")), texts(of_meta("committees")))
        });
        Self {
            version,
            last: log.get(&version).cloned(),
            now,
            consented: var("consented")
                .set()
                .unwrap()
                .map(|pair| {
                    let mut pair = pair.tuple().unwrap();
                    let p = text(pair.next().unwrap());
                    (p, Proposed::read(pair.next().unwrap()))
                })
                .collect(),
            followed: nats(var("followed")),
            believed: var("believed")
                .map()
                .unwrap()
                .map(|(s, registry)| (nat(s), Model::read(registry)))
                .collect(),
            trusted: step.var("trusted").ok().map(nats),
            seats: seats.collect(),
            held: var("held")
                .map()
                .unwrap()
                .map(|(s, held)| (nat(s), Held::read(held)))
                .collect(),
        }
    }
}

fn nat(term: Term<'_>) -> u64 {
    term.nat().unwrap()
}

fn text(term: Term<'_>) -> String {
    term.text().unwrap().to_owned()
}

fn texts(set: Term<'_>) -> BTreeSet<String> {
    set.set().unwrap().map(text).collect()
}

fn nats(map: Term<'_>) -> BTreeMap<u64, u64> {
    map.map()
        .unwrap()
        .map(|(key, value)| (nat(key), nat(value)))
        .collect()
}

fn named_nats(map: Term<'_>) -> BTreeMap<String, u64> {
    map.map()
        .unwrap()
        .map(|(key, value)| (text(key), nat(value)))
        .collect()
}

/// The action that led to a state.
#[derive(Debug)]
enum Action {
    /// The ghost `consent`, which changes nothing the code holds.
    Consent,
    /// `record`: the mutation, and every principal that signed it.
    Record {
        proposed: Proposed,
        signers: BTreeSet<String>,
    },
    /// `follow(s, v)`.
    Follow { s: u64, v: u64 },
    /// `succeed(s)`.
    Succeed { s: u64 },
}

impl Action {
    /// The action that led from `before` to `after`, the state of `step`.
    fn read(step: Step<'_>, before: &State, after: &State) -> Self {
        match step.action().unwrap() {
            "consent" => Self::Consent,
            // `record`'s choice of `m` names what one of its branches
            // would pick, so the mutation is the one the log gained.
            "record" => {
                let proposed = after.last.clone().unwrap();
                let signers = principals()
                    .filter(|p| {
                        faulty(p)
                            || before
                                .consented
                                .contains(&((*p).to_owned(), proposed.clone()))
                    })
                    .map(str::to_owned)
                    .collect();
                Self::Record { proposed, signers }
            }
            "follow" => Self::Follow {
                s: nat(step.pick("s").unwrap()),
                v: nat(step.pick("v").unwrap()),
            },
            "succeed" => {
                let epochs = |state: &State| state.trusted.clone().unwrap();
                let (before, after) = (epochs(before), epochs(after));
                let s = after.into_iter().find(|(s, epoch)| before[s] < *epoch);
                Self::Succeed { s: s.unwrap().0 }
            }
            other => panic!("unknown action {other}"),
        }
    }
}

// --- The replay ---

/// The code: s0's ledger, at each version the run reached, and the
/// replicas of the shards that follow it.
#[derive(Debug)]
struct Replay {
    name: String,
    step: usize,
    registry: Registry,
    meta: Ledger,
    /// s0's ledger at each of the model's versions, from 0.
    at: Vec<Ledger>,
    /// The code's version that is the model's 0: the registry holds the
    /// operators, nodes and namespaces of the instance by then.
    base: u64,
    /// The last view of a block the replay decided.
    view: u64,
    replicas: BTreeMap<u64, Ledger>,
    /// What each of s0's committees handed it on by, from the first.
    handed: Vec<Succession>,
}

impl Replay {
    /// s0 with the instance's operators admitted, its nodes recorded and
    /// its crash fault tolerant namespaces claimed.
    fn new(trace: String) -> Self {
        let registry = Registry::new(ShardId::META, &change(0, &FIRST));
        let meta = Ledger::new(ShardState::new(
            Shard::whole(NamespaceId::DEFAULT, ShardId::META),
            KvState::default(),
        ))
        .ruled(Arc::new(registry.clone()));
        let mut replay = Self {
            name: trace,
            step: 0,
            registry,
            meta,
            at: Vec::new(),
            base: 0,
            view: 0,
            replicas: BTreeMap::new(),
            handed: Vec::new(),
        };
        let domain = replay.domain(0);
        let mut preamble = Vec::new();
        for (name, _) in OPERATORS {
            let key = operator(name).verifying_key();
            let statement = OperatorCertificate::statement(&key, domain);
            preamble.push(Mutation::Operator(OperatorCertificate::new(
                key,
                signed(&FIRST, &statement),
                operator(name).sign(&statement),
            )));
        }
        for machine in MACHINES {
            let place = Place::new(
                "japan".parse().unwrap(),
                machine.datacenter.parse().unwrap(),
            );
            let recorded = Node::new(
                NodeId::new(machine.id),
                key(machine.id).verifying_key(),
                principal(machine.operator),
                Declaration::new(place, Capacity::new(machine.cores, 32, 1000)),
            );
            let signature = operator(machine.operator).sign(&recorded.statement(domain));
            preamble.push(Mutation::Node(NodeCertificate::new(recorded, signature)));
            let own = key(machine.id);
            preamble.push(pledging(machine.id, &pledged(machine.id, 1), &own, domain));
        }
        for (name, id, owner) in CLAIMED {
            let claim = Claim::new(
                Named::new(NamespaceId::new(id), name.parse().unwrap()),
                principal(owner),
            );
            let signature = operator(owner).sign(&claim.statement(domain));
            preamble.push(Mutation::Claim(ClaimCertificate::new(claim, signature)));
        }
        for mutation in &preamble {
            let settled = replay.settle(mutation);
            assert!(
                matches!(settled, Settled::Applied(_)),
                "the instance: {mutation:?} settled as {settled:?}"
            );
        }
        replay.base = Registry::version(replay.meta.kv()).unwrap();
        replay.at.push(replay.meta.clone());
        replay
    }

    fn context(&self) -> String {
        format!("{}, step {}", self.name, self.step)
    }

    /// The domain shard `s` signs in at s0's state now.
    fn domain(&self, s: u64) -> Domain {
        self.vouchers(s).domain()
    }

    fn vouchers(&self, s: u64) -> Vouchers {
        self.registry
            .standing(self.meta.kv(), ShardId::new(s))
            .unwrap()
            .unwrap_or_else(|| panic!("{}: no shard s{s}", self.context()))
            .vouchers()
            .clone()
    }

    /// The signatures, on `statement`, of the members of shard `s`'s
    /// committee among `signers`.
    fn signed_by(
        &self,
        s: u64,
        signers: &BTreeSet<String>,
        statement: &[u8],
    ) -> oleaph_bft::Signatures {
        let vouchers = self.vouchers(s);
        voted(vouchers.committee(), &self.among(s, signers), statement)
    }

    /// The ids of the members of shard `s`'s committee among `signers`.
    fn among(&self, s: u64, signers: &BTreeSet<String>) -> Vec<u64> {
        self.vouchers(s)
            .committee()
            .members()
            .filter(|id| signers.contains(node(*id)))
            .map(NodeId::get)
            .collect()
    }

    /// The key that gives `operator`'s word: its own if it signed, and
    /// the faulty operator's, which the code must refuse, if not.
    fn word(operator_name: &str, signers: &BTreeSet<String>) -> Operator {
        if signers.contains(operator_name) {
            operator(operator_name)
        } else {
            operator(FAULTY)
        }
    }

    /// The charter of `shard` to `members`, keeping `name`, signed by
    /// `signers`.
    fn charter(
        &self,
        shard: u64,
        members: &BTreeSet<String>,
        name: &str,
        signers: &BTreeSet<String>,
    ) -> Mutation {
        let ids: Vec<u64> = members.iter().map(|m| machine(m).id).collect();
        let charter = Charter::new(ShardId::new(shard), change(0, &ids))
            .unwrap()
            .keeping(Named::new(namespace(name), name.parse().unwrap()));
        let by_meta = self.signed_by(0, signers, &charter.statement(self.domain(0)));
        let own_ids: Vec<u64> = members
            .iter()
            .filter(|m| signers.contains(*m))
            .map(|m| machine(m).id)
            .collect();
        let own = signed(&own_ids, &charter.statement(charter.vouchers().domain()));
        Mutation::Charter(CharterCertificate::new(charter, by_meta, own))
    }

    /// The change of `shard` to `members` in `epoch`, with which the
    /// members of its committee among `signers` closed the epoch before.
    fn handover(
        &self,
        shard: u64,
        epoch: u64,
        (members, anew): (&BTreeSet<String>, &BTreeSet<String>),
        signers: &BTreeSet<String>,
    ) -> Mutation {
        let anew: BTreeSet<u64> = anew.iter().map(|m| machine(m).id).collect();
        let ids: Vec<u64> = members.iter().map(|m| machine(m).id).collect();
        let vouchers = self.vouchers(shard);
        // A member stays under its key, which the model leaves out, and a
        // node that comes, or lost its key, votes with the one it pledged
        // last.
        let seats = ids.iter().map(|id| {
            let member = NodeId::new(*id);
            let pledge = Registry::pledged(self.meta.kv(), member).unwrap();
            let pledged = pledge.map(|pledge| pledge.key().clone());
            let now = vouchers.committee().key(member).cloned();
            let key = now.filter(|_| !anew.contains(id)).or(pledged);
            (
                member,
                key.unwrap_or_else(|| self::pledged(*id, 1).verifying_key()),
            )
        });
        let seats = Committee::new(seats.collect()).unwrap();
        let peers = change(epoch, &ids).peers().clone();
        let next = Change::new(Epoch::new(epoch), seats, peers).unwrap();
        let signers = voting(vouchers.committee(), &self.among(shard, signers));
        let signers = signers.iter().map(|(member, key)| (*member, key));
        Mutation::Change {
            shard: ShardId::new(shard),
            succession: Succession::sign(next, Milestone::NONE, vouchers.domain(), signers),
        }
    }

    /// The code's mutation that records `feed` for `shard`, signed by
    /// `signers` of its committee and, if it grants a span, by the
    /// operator it names, whose word the registry takes only if the
    /// namespace is that operator's, as the model's `Feed` asks.
    fn feeding(
        &self,
        shard: u64,
        feed: Feed,
        by: Option<&Operator>,
        signers: &BTreeSet<String>,
    ) -> Mutation {
        let feeding = Feeding::new(ShardId::new(shard), feed);
        let statement = feeding.statement(self.domain(shard));
        Mutation::Feed(FeedingCertificate::new(
            feeding,
            self.signed_by(shard, signers, &statement),
            by.map(|operator| operator.sign(&statement)),
        ))
    }

    /// The anchor of shard `s`'s ledger at `height`, which those of
    /// `signers` in its committee say they applied.
    fn anchor(&self, s: u64, height: u64, signers: &BTreeSet<String>) -> Mutation {
        let applied = Said::new(Height::new(height), Digest::new([7; 32]));
        let vouchers = self.vouchers(s);
        let attesters = voting(vouchers.committee(), &self.among(s, signers));
        let certificate = attested(applied, attesters, vouchers.domain());
        Mutation::Anchor(AnchorCertificate::new(ShardId::new(s), certificate))
    }

    /// The code's mutation for the model's `proposed`, signed by
    /// `signers`.
    fn mutation(&self, proposed: &Proposed, signers: &BTreeSet<String>) -> Mutation {
        let meta = self.domain(0);
        match proposed {
            Proposed::Charter {
                shard,
                members,
                name,
            } => self.charter(*shard, members, name, signers),
            Proposed::Change {
                shard,
                epoch,
                members,
                anew,
            } => self.handover(*shard, *epoch, (members, anew), signers),
            Proposed::Mix {
                shard,
                namespace: name,
            } => {
                let leave = Leave::new(ShardId::new(*shard), namespace(name));
                let (_, _, owner) = CLAIMED
                    .into_iter()
                    .find(|(claimed, _, _)| claimed == name)
                    .unwrap();
                Mutation::Leave(LeaveCertificate::new(
                    leave,
                    self.signed_by(*shard, signers, &leave.statement(self.domain(*shard))),
                    Self::word(owner, signers).sign(&leave.statement(meta)),
                ))
            }
            Proposed::Feed { shard, fed } => {
                self.feeding(*shard, fed.feed(), Some(&operator(&fed.operator)), signers)
            }
            Proposed::Unfeed {
                shard,
                namespace: source,
                operator,
            } => self.feeding(
                *shard,
                Feed::withdrawn(principal(operator), namespace(source)),
                None,
                signers,
            ),
            Proposed::Locate {
                operator: name,
                serial,
            } => {
                let peers = change(0, &[machine(&format!("{name}1")).id])
                    .peers()
                    .clone();
                let region = Region::new(principal(name), *serial, peers).unwrap();
                let signature = Self::word(name, signers).sign(&region.statement(meta));
                Mutation::Locate(RegionCertificate::new(region, signature))
            }
            Proposed::Listen { node: name, serial } => {
                let machine = machine(name);
                let peer = change(0, &[machine.id])
                    .peers()
                    .values()
                    .next()
                    .unwrap()
                    .clone();
                let listening = Listening::new(NodeId::new(machine.id), *serial, peer);
                let signature =
                    Self::word(machine.operator, signers).sign(&listening.statement(meta));
                Mutation::Listen(ListeningCertificate::new(listening, signature))
            }
            Proposed::Require(required) => {
                let requirements = Requirements::new(
                    required.serial,
                    Capacity::new(required.least, 32, 1000),
                    Share::Any,
                    required.share.code(),
                    Lapses::default(),
                );
                let statement = requirements.statement(meta);
                Mutation::Require(RequirementsCertificate::new(
                    requirements,
                    self.signed_by(0, signers, &statement),
                ))
            }
            Proposed::Split { shard, epoch, at } => {
                let division = Division::new(
                    ShardId::new(*shard),
                    oleaph_shard::Epoch::new(*epoch),
                    key_at(*at),
                    heirs(self.vouchers(*shard).committee()),
                );
                let statement = division.statement(self.domain(*shard));
                Mutation::Split(DivisionCertificate::new(
                    division,
                    self.signed_by(*shard, signers, &statement),
                ))
            }
            Proposed::Anchor { shard, height } => self.anchor(*shard, *height, signers),
            Proposed::Pledge { node: name, key } => {
                let id = machine(name).id;
                // The key the node is enrolled under, or another's if it
                // did not sign.
                let signer = if signers.contains(name) { id } else { 99 };
                pledging(id, &pledged(id, *key), &self::key(signer), meta)
            }
        }
    }

    /// How `mutation`, signed by a client, settles in a block of its own
    /// of s0's.
    fn settle(&mut self, mutation: &Mutation) -> Settled {
        self.view += 1;
        let vouchers = self.vouchers(0);
        settle(
            &mut self.meta,
            self.view,
            mutation.encode().unwrap(),
            &vouchers,
        )
    }

    fn record(&mut self, proposed: &Proposed, signers: &BTreeSet<String>, version: u64) {
        let mutation = self.mutation(proposed, signers);
        let settled = self.settle(&mutation);
        assert_eq!(
            settled,
            Settled::Applied(Applied::Data(Outcome::Committed(Version::new(
                self.base + version
            )))),
            "{}: the model records {proposed:?}, signed by {signers:?}",
            self.context()
        );
        if let Mutation::Change { shard, succession } = mutation
            && shard == ShardId::META
        {
            self.handed.push(succession);
        }
        self.at.push(self.meta.clone());
        assert_eq!(
            self.at.len(),
            usize::try_from(version + 1).unwrap(),
            "{}: one ledger for each version",
            self.context()
        );
    }

    /// The vouchers of s0's first committee.
    fn first(&self) -> Vouchers {
        self.registry
            .standing(self.at[0].kv(), ShardId::META)
            .unwrap()
            .unwrap()
            .vouchers()
            .clone()
    }

    /// Takes the replica of shard `s` out: a new one, on its charter's
    /// terms, when it has none yet.
    fn replica(&mut self, s: u64) -> Ledger {
        self.replicas.remove(&s).unwrap_or_else(|| {
            let terms = Terms::first()
                .with(Setting::Peer(
                    ShardId::META,
                    NamespaceId::DEFAULT,
                    self.first(),
                ))
                .with(Setting::Follow(ShardId::META));
            Ledger::new(ShardState::new(
                Shard::whole(namespace(LEDGER.0), ShardId::new(s)),
                KvState::default(),
            ))
            .on(terms)
            .listed(Arc::new(Listings::new()))
        })
    }

    /// Has shard `s` believe the committee that the one it believes of s0
    /// handed it on to.
    fn succeed(&mut self, s: u64) {
        let mut replica = self.replica(s);
        let believed = replica.terms().believes(ShardId::META).unwrap().epoch();
        let next = &self.handed[usize::try_from(believed.get()).unwrap()];
        let mut bytes = Vec::new();
        next.encode(&mut bytes).unwrap();
        let order = Order::Succeed(bytes).encode();
        let settled = replica.advance(Time::ZERO, [order.as_slice()], &self.first());
        assert_eq!(
            settled.unwrap(),
            [Settled::Succeeded(Epoch::new(believed.get() + 1))],
            "{}: s{s} believes s0's next committee",
            self.context()
        );
        drop(self.replicas.insert(s, replica));
    }

    /// Has shard `s` believe s0's committee of `epoch`.
    fn catch_up(&mut self, s: u64, epoch: u64) {
        let from = self.replicas.get(&s).map_or(0, |replica| {
            let vouchers = replica.terms().believes(ShardId::META);
            vouchers.unwrap().epoch().get()
        });
        for _ in from..epoch {
            self.succeed(s);
        }
    }

    fn follow(&mut self, s: u64, v: u64) {
        let first = self.first();
        let mut replica = self.replica(s);
        let believed = replica.terms().believes(ShardId::META).unwrap().clone();
        // The committee the follower believes of s0 attests s0's state.
        let attesters: Vec<u64> = believed.committee().members().map(NodeId::get).collect();
        let listed = listing(
            &self.at[usize::try_from(v).unwrap()],
            ShardId::new(s),
            voting(believed.committee(), &attesters),
            believed.domain(),
        );
        self.view += 1;
        let order = listed.order().unwrap().encode();
        let settled = replica
            .advance(Time::ZERO, [order.as_slice()], &first)
            .unwrap();
        let [Settled::Listed(version, born)] = settled.as_slice() else {
            panic!(
                "{}: s{s} follows version {v}, but settled {settled:?}",
                self.context()
            );
        };
        assert_eq!(
            *version,
            self.base + v,
            "{}: s{s}'s version",
            self.context()
        );
        for parted in born {
            let new = parted.shard().get();
            let ledger = Ledger::born(parted.clone())
                .unwrap()
                .listed(Arc::new(Listings::new()));
            assert!(
                self.replicas.insert(new, ledger).is_none(),
                "{}: s{s} splits off s{new}, which has a replica",
                self.context()
            );
        }
        drop(self.replicas.insert(s, replica));
    }

    fn take(&mut self, action: &Action, after: &State) {
        match action {
            Action::Consent => {}
            Action::Record { proposed, signers } => self.record(proposed, signers, after.version),
            Action::Follow { s, v } => {
                if after.trusted.is_none() {
                    self.catch_up(*s, after.believed[s].epochs[&0]);
                }
                self.follow(*s, *v);
            }
            Action::Succeed { s } => self.succeed(*s),
        }
    }

    /// Checks that s0's registry says what `model` does.
    fn compare_registry(&self, model: &Model, version: u64) {
        let context = self.context();
        let kv = self.meta.kv();
        assert_eq!(
            Registry::version(kv).unwrap(),
            self.base + version,
            "{context}: version"
        );
        let shards: BTreeMap<u64, (BTreeSet<String>, Epoch)> = self
            .registry
            .shards(kv)
            .unwrap()
            .into_iter()
            .map(|(id, standing)| {
                let members = members(standing.vouchers());
                (id.get(), (members, standing.epoch()))
            })
            .collect();
        let expected: BTreeMap<u64, (BTreeSet<String>, Epoch)> = model
            .committees
            .iter()
            .map(|(s, members)| (*s, (members.clone(), Epoch::new(model.epochs[s]))))
            .collect();
        assert_eq!(shards, expected, "{context}: committees and epochs");
        for s in model.committees.keys() {
            let leaves: BTreeSet<NamespaceId> =
                model.mixed[s].iter().map(|n| namespace(n)).collect();
            assert_eq!(
                Registry::leaves(kv, ShardId::new(*s)).unwrap(),
                leaves,
                "{context}: the namespaces s{s} takes the word of"
            );
            assert_eq!(
                Registry::feeds(kv, ShardId::new(*s)).unwrap(),
                Fed::all(model.feeds.get(s).into_iter().flatten()),
                "{context}: who feeds s{s}"
            );
        }
        for name in CLAIMED
            .into_iter()
            .map(|(name, _, _)| name)
            .chain([LEDGER.0])
        {
            assert_eq!(
                Registry::named(kv, &name.parse().unwrap())
                    .unwrap()
                    .is_some(),
                model.names.contains(name),
                "{context}: whether {name} is handed out"
            );
        }
        for (name, _) in OPERATORS {
            let serial = Registry::region(kv, principal(name))
                .unwrap()
                .map_or(0, |region| region.serial());
            assert_eq!(serial, model.regions[name], "{context}: {name}'s region");
        }
        for machine in MACHINES {
            let serial = Registry::listening(kv, NodeId::new(machine.id))
                .unwrap()
                .map_or(0, |listening| listening.serial());
            assert_eq!(
                serial, model.listens[machine.name],
                "{context}: where {} listens",
                machine.name
            );
        }
        self.compare_pledges(model);
        let requirements = Registry::requirements(kv).unwrap();
        assert_eq!(
            (
                requirements.serial(),
                requirements.least().cores(),
                requirements.datacenter()
            ),
            (
                model.requirements.serial,
                model.requirements.least,
                model.requirements.share.code()
            ),
            "{context}: requirements"
        );
        for s in model.committees.keys() {
            let height = Registry::anchor(kv, ShardId::new(*s))
                .unwrap()
                .map_or(0, |anchor| anchor.applied().height().get());
            assert_eq!(
                height,
                model.anchors.get(s).copied().unwrap_or(0),
                "{context}: s{s}'s anchor"
            );
        }
        for s in SHARDS {
            assert_eq!(
                Registry::span(kv, ShardId::new(s)).unwrap(),
                model.spans.get(&s).map(|held| held.shard(s)),
                "{context}: s{s}'s span"
            );
        }
    }

    /// Checks that s0's registry holds the keys nodes vote with next as
    /// `model` does.
    fn compare_pledges(&self, model: &Model) {
        let (context, kv) = (self.context(), self.meta.kv());
        for (name, key) in model.pledge.iter().flatten() {
            let id = machine(name).id;
            let pledge = Registry::pledged(kv, NodeId::new(id)).unwrap();
            assert_eq!(
                pledge.map(|pledge| pledge.key().clone()),
                (*key > 0).then(|| pledged(id, *key).verifying_key()),
                "{context}: the key {name} votes with next"
            );
        }
    }

    /// Checks that the replicas hold and follow what `model` says.
    fn compare_replicas(&self, model: &State) {
        let context = self.context();
        let spans: BTreeMap<u64, Shard> = self
            .replicas
            .iter()
            .map(|(s, replica)| (*s, replica.shard().clone()))
            .collect();
        let held: BTreeMap<u64, Shard> = model
            .held
            .iter()
            .map(|(s, held)| (*s, held.shard(*s)))
            .collect();
        assert_eq!(spans, held, "{context}: the replicas' spans");
        for (s, replica) in &self.replicas {
            let terms = replica.terms();
            let followed = model.followed[s];
            let version = if followed == 0 {
                0
            } else {
                self.base + followed
            };
            assert_eq!(
                terms.following(),
                Some((ShardId::META, version)),
                "{context}: the version s{s} follows"
            );
            let believed = &model.believed[s];
            let trusted = model
                .trusted
                .as_ref()
                .map_or(believed.epochs[&0], |of| of[s]);
            let vouchers = terms.believes(ShardId::META).unwrap();
            assert_eq!(
                (vouchers.epoch().get(), members(vouchers)),
                (trusted, model.seats[&trusted].clone()),
                "{context}: the committee s{s} believes of s0"
            );
            for t in SHARDS.into_iter().skip(1) {
                assert_eq!(
                    terms.believes(ShardId::new(t)).map(members),
                    believed.committees.get(&t).cloned(),
                    "{context}: the committee s{s} believes of s{t}"
                );
            }
            let shown = terms.to_string();
            let mixed: BTreeSet<&str> = shown
                .split(", ")
                .filter_map(|part| part.strip_prefix("mix "))
                .collect();
            let expected: BTreeSet<String> = believed
                .mixed
                .get(s)
                .into_iter()
                .flatten()
                .map(|name| namespace(name).to_string())
                .collect();
            assert_eq!(
                mixed,
                expected.iter().map(String::as_str).collect(),
                "{context}: the namespaces s{s} takes the word of"
            );
            assert_eq!(
                terms.feeds(),
                &Fed::all(believed.feeds.get(s).into_iter().flatten()),
                "{context}: who s{s} believes feeds it"
            );
        }
    }

    fn compare(&self, model: &State) {
        self.compare_registry(&model.now, model.version);
        self.compare_replicas(model);
    }

    fn replay(mut self, trace: &Trace) {
        let mut steps = trace.steps();
        let mut before = State::read(steps.next().expect("an initial state"));
        self.compare(&before);
        for step in steps {
            self.step += 1;
            let after = State::read(step);
            let action = Action::read(step, &before, &after);
            self.take(&action, &after);
            self.compare(&after);
            before = after;
        }
    }
}

/// The `nth` key node `node` pledges, from 1: none that a charter seats it
/// under, and none that it votes with in a shard split from another.
fn pledged(node: u64, nth: u64) -> SigningKey {
    numbered(node, u8::try_from(nth * 4).unwrap())
}

/// The model's names of the members of the committee of `vouchers`.
fn members(vouchers: &Vouchers) -> BTreeSet<String> {
    vouchers
        .committee()
        .members()
        .map(|id| node(id).to_owned())
        .collect()
}

#[test]
fn the_code_follows_the_model() {
    let fixed = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../specs/registry/traces");
    let paths = traces("OLEAPH_REGISTRY_TRACES", &fixed).unwrap();
    assert!(!paths.is_empty(), "no traces to replay");
    // Operators sign with SLH-DSA, a fifth of a second a signature: the
    // traces replay side by side, one to a core, since a trace is large in
    // memory and the nightly run replays a thousand.
    let cores = std::thread::available_parallelism().map_or(1, NonZeroUsize::get);
    let taken = AtomicUsize::new(0);
    let next = || paths.get(taken.fetch_add(1, Ordering::Relaxed));
    std::thread::scope(|scope| {
        for _ in 0..cores {
            let _replaying = scope.spawn(|| std::iter::from_fn(next).for_each(|path| replay(path)));
        }
    });
}

/// Replays the trace in the file `path`.
fn replay(path: &Path) {
    let trace = Trace::read(path).unwrap();
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    assert!(
        name.starts_with("n4f1"),
        "{name}: no instance of registry.qnt"
    );
    Replay::new(name).replay(&trace);
}
