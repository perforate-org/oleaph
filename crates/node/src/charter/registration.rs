//! A registration in the global meta shard's registry: the file the
//! operators of a BFT shard pass around, sign, and submit, so that every
//! shard that follows the registry learns its committee.
//!
//! ```text
//! # a comment
//! registry <id>
//! shard <id> | operator <key>
//!   | node <id> <enrolment key> <operator> <region> <data center> <cores> <memory GiB> <Mbit/s>
//!   | namespace <id> <name> <operator> | region <operator> <serial>
//!   | requirements <serial> <cores> <memory GiB> <Mbit/s> <region share>
//!     <data center share> <margin %> <least turns> <stop turns>
//!     [<ceiling> [<term>]]
//!   | listen <node> <serial> <addr> <transport key> <operator>
//! namespace <id> <name>
//! leave <namespace id> <operator>
//! feed <importer> <namespace id> <start>..[<end>]
//! unfeed <importer> <namespace id>
//! entry <id> <addr> <transport key>
//! epoch 0
//! member <id> <addr> <transport key> <vote key> <operator>
//! endorsement <id> <signature>
//! vouch <id> <signature>
//! signature <signature>
//! ```
//!
//! `registry` names the shard that keeps the registry, one whose charter
//! has a `registry` line. A registration records one of nine things.
//!
//! - **An operator**, `operator <key>`: the operator's pair of keys,
//!   ML-DSA-87 and SLH-DSA-SHA2-128s, as `oleaph operator key <secret>`
//!   prints them from a secret the operator keeps apart from any node;
//!   the principal it prints after them names the operator from then on.
//!   It needs a quorum of the registry's committee of today, whose
//!   `vouch` lines sign it, and the operator's own `signature`, by both
//!   keys.
//! - **A node**, `node <id> <enrolment key> <operator>` followed by
//!   `<region> <datacenter> <cores> <memory GiB> <Mbit/s>`: the operator,
//!   by its principal, vouches for the
//!   node as its own with a `signature`, and declares where it stands and
//!   what it runs on. The key is the one the node is enrolled under for
//!   good, as `oleaph key <dir> --enrolment` prints it: it votes nowhere,
//!   but signs which keys the node votes with. A committee seats only
//!   recorded nodes, one of each operator, and one that takes a member's
//!   place under a key it pledged to the registry, which it does by
//!   itself ([`attend`](crate::chores::committees::attend)).
//! - **A shard**, `shard <id>` with the `member` lines of its committee,
//!   as its [charter](oleaph_charter) or a [proposal](crate::charter::proposal)
//!   names them, in its first epoch, which an `epoch 0` line may say. It
//!   charters the shard in the registry: every member of the shard's first
//!   committee endorses it in the shard's domain, by the key it is
//!   enrolled under, and a quorum of the registry's
//!   committee vouches for it in the registry's. A charter with a
//!   `namespace <id> <name>` line, as the shard's own charter has, keeps
//!   that Byzantine fault tolerant namespace, so that clients find it by
//!   its name. The members of the registry record the committees after the
//!   first by themselves, on the word of the shard's members that an epoch
//!   ended ([`attend`](crate::chores::committees::attend)).
//! - **A namespace**, `namespace <id> <name> <operator>`: the operator
//!   claims the crash fault tolerant namespace as its own with a
//!   `signature`. The registry hands out each id and name once, to a
//!   namespace of either kind.
//! - **A leave**, `shard <id>` with `leave <namespace id> <operator>` and
//!   no `member` lines: the shard takes the namespace's word in
//!   transactions that span both, with a quorum of the shard's committee
//!   of today, whose `endorsement` lines sign it, and the `signature` of
//!   the namespace's operator, which the line names.
//! - **A feed**, `shard <id>` with `feed <importer> <namespace id>
//!   <start>..[<end>]` and no `member` lines: the importer, a node's
//!   caller as `oleaph key <dir> --caller` prints its principal, may
//!   import the crash fault tolerant namespace's keys into the span of
//!   the shard, in place of the span it fed from the namespace before.
//!   The shard takes the keys on the importer's word, so a quorum of its
//!   committee of today signs it with `endorsement` lines, and the
//!   namespace's operator with a `signature`, in the shard's domain.
//!   `unfeed <importer> <namespace id>` in its place takes the feed away
//!   on the committee's signatures alone: imports it let open before
//!   still seal or drop.
//! - **A region**, `region <operator> <serial>` with one to sixteen
//!   `entry` lines: the members of the operator's region meta, and where
//!   each listens, so that a client finds where the operator's crash
//!   fault tolerant namespaces are placed. The operator says it with a
//!   `signature`; each says more than the one before it, by a greater
//!   serial, and stands in its place.
//! - **Where a node listens**, `listen <node> <serial> <addr> <transport
//!   key> <operator>`: the node's operator says it with a `signature`, so
//!   that a committee can seat the node in a member's place; each word
//!   says more than the one before it, by a greater serial.
//! - **Requirements**, `requirements <serial> ...`: what the registry
//!   requires of the members of committees seated from then on. A member
//!   runs on at least the cores, memory and bandwidth; a region and a
//!   data center each hold as many members as its share lets, `any`,
//!   `faults` (as many as the committee tolerates faults of) or a count;
//!   and a member is a candidate for replacement once its missed turns
//!   as leader, over at least `least turns` of them, run past the
//!   committee's 75th percentile by more than `margin %`, and has
//!   plainly stopped after `stop turns` missed in a row. A word after
//!   those, if any, is how large a shard grows before its committee splits
//!   it, a count and a unit such as `128MiB`, which it is unless given; and
//!   one after that how long a committee goes on under the same keys, such
//!   as `7d`, which it is unless given. It needs a
//!   quorum of the registry's committee of today, whose `vouch` lines
//!   sign it, and each set has a greater serial than the one before it.
//!
//! Each member checks the file and signs it with `vouch <file>` on its
//! node's console, which prints the lines that node signs, if any, to add
//! to the file. Where the file needs an operator's `signature`, it also
//! prints what the operator signs, for `oleaph operator sign <secret>
//! <statement>`, which prints the line to add. Once they are all there,
//! any member of the registry submits it with `register <file>`.

use std::collections::BTreeMap;

use oleaph_bft::{Change, Domain, Epoch, Feed, Grant, Rejection, Signatures, Succession, Unfit};
use oleaph_consensus::Peer;
use oleaph_crypto::{DualKey, DualSignature, Principal, Signature};
use oleaph_meta::global::{
    Capacity, Charter, CharterCertificate, Claim, ClaimCertificate, Declaration, Feeding,
    FeedingCertificate, Lapses, Leave, LeaveCertificate, Listening, ListeningCertificate,
    MAX_ENTRIES, Mutation, Named, Node, NodeCertificate, OperatorCertificate, Place, Region,
    RegionCertificate, Requirements, RequirementsCertificate,
};
use oleaph_net::BftReplica;
use oleaph_raft::NodeId;
use oleaph_shard::{NamespaceId, ShardId};

use crate::args::{addr, key, span};
use crate::charter::votes::Credentials;
use crate::charter::{endorsement, endorsement_line};
use oleaph_charter::{Form, Problem, Seats, read_lines, shard_line};

/// A registration and the signatures gathered for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Registration {
    registry: ShardId,
    entry: Entry,
    endorsements: BTreeMap<NodeId, Signature>,
}

/// What a registration records.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Entry {
    /// A new shard, vouched for by the registry's committee.
    Charter {
        charter: Charter,
        vouches: BTreeMap<NodeId, Signature>,
    },
    /// An operator, which the registry's committee admits.
    Operator {
        key: DualKey,
        vouches: BTreeMap<NodeId, Signature>,
        signature: Option<DualSignature>,
    },
    /// A node, which its operator vouches for.
    Node {
        node: Node,
        signature: Option<DualSignature>,
    },
    /// A namespace, which its operator claims.
    Claim {
        claim: Claim,
        signature: Option<DualSignature>,
    },
    /// A shard's leave to take the word of a namespace, which `operator`
    /// runs.
    Leave {
        leave: Leave,
        operator: Principal,
        signature: Option<DualSignature>,
    },
    /// A shard's leave to take the imports of a caller, which the
    /// namespace's operator signs for when it grants a span.
    Feed {
        feeding: Feeding,
        signature: Option<DualSignature>,
    },
    /// Where an operator's region meta listens, as the operator says.
    Region {
        region: Region,
        signature: Option<DualSignature>,
    },
    /// Where a node listens, as `operator`, which runs it, says.
    Listen {
        listening: Listening,
        operator: Principal,
        signature: Option<DualSignature>,
    },
    /// What members must meet, which the registry's committee sets.
    Requirements {
        requirements: Requirements,
        vouches: BTreeMap<NodeId, Signature>,
    },
}

/// Why a node does not endorse a registration as a member of the
/// committee of the shard it registers.
#[derive(Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Unendorsed {
    /// The committee does not hold the node.
    #[error(transparent)]
    Rejected(#[from] Rejection),
    /// The charter names another committee than the one the node's replica
    /// went on from.
    #[error("the first committee of {0} is another, or its members vote with other keys")]
    Other(ShardId),
}

/// What is wrong with a registration.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum RegistrationError {
    /// One line is wrong.
    #[error("line {line}: {problem}")]
    Line {
        /// Its number, from 1.
        line: usize,
        /// What is wrong with it.
        problem: Problem,
    },
    /// No line names the registry.
    #[error("no `registry <id>` line")]
    NoRegistry,
    /// No line names what it records.
    #[error(
        "no `shard <id>`, `operator <key>`, `node <id> <key> <operator> ...`, \
         `namespace <id> <name> <operator>`, `region <operator> <serial>`, \
         `listen <node> <serial> ...` or `requirements <serial> ...` line"
    )]
    NoSubject,
    /// Lines that name more than one thing to record.
    #[error(
        "a registration records one shard, operator, node, namespace, region, node's \
         address or set of requirements"
    )]
    Subjects,
    /// A region without an `entry` line, or with more than
    /// [`MAX_ENTRIES`].
    #[error("a region lists one to {MAX_ENTRIES} `entry` lines")]
    Entries,
    /// `vouch` lines on what the registry's committee need not vouch for.
    #[error("only a charter, an operator or requirements take `vouch` lines")]
    Vouched,
    /// An `epoch` line after the first: the registry learns how an epoch
    /// ended from the shard's members, not from a file.
    #[error("a registration charters a shard in `epoch 0`, not in {0}")]
    Later(Epoch),
    /// A `leave` or `feed` line without a `shard` line, with `member` or
    /// `epoch` lines, or with each other; a `feed` with a `signature`; a
    /// `namespace <id> <name>` line on anything but a charter; or an
    /// `entry` line on anything but a region.
    #[error(
        "a `leave` or `feed` line goes with a `shard` line, and no `member` or `epoch` \
         lines, and a `feed` with no `signature`; \
         a `namespace <id> <name>` line goes with a charter; \
         an `entry` line goes with a region"
    )]
    Stray,
    /// An operator, a node, a namespace, a leave or a region without its
    /// operator's `signature` line.
    #[error("no `signature <signature>` line of its operator")]
    Unsigned,
    /// The members make no committee: no line names one, or two vote
    /// with the same key.
    #[error("the members make no committee: {0}")]
    Committee(#[from] Unfit),
}

/// The lines of a registration read so far.
#[derive(Default)]
struct Draft {
    registry: Option<ShardId>,
    shard: Option<ShardId>,
    operator: Option<DualKey>,
    node: Option<Node>,
    claim: Option<Claim>,
    keeps: Option<Named>,
    leave: Option<(NamespaceId, Principal)>,
    feed: Option<Feed>,
    region: Option<(Principal, u64)>,
    requirements: Option<Requirements>,
    listen: Option<(Listening, Principal)>,
    entries: BTreeMap<NodeId, Peer>,
    epoch: Option<Epoch>,
    seats: Seats,
    endorsements: BTreeMap<NodeId, Signature>,
    vouches: BTreeMap<NodeId, Signature>,
    signature: Option<DualSignature>,
}

impl Draft {
    /// Takes in one line.
    fn line(&mut self, words: &[&str]) -> Result<(), Problem> {
        match words {
            ["registry", id] => shard_line(&mut self.registry, id),
            ["shard", id] => shard_line(&mut self.shard, id),
            ["operator", text] => {
                let operator = text.parse().map_err(|_| Problem::Unreadable)?;
                once(&mut self.operator, operator)
            }
            [
                "node",
                id,
                text,
                operator,
                region,
                datacenter,
                cores,
                memory,
                bandwidth,
            ] => {
                let (Some(id), Some(key), Ok(operator)) =
                    (id.parse().ok(), key(text), operator.parse::<Principal>())
                else {
                    return Err(Problem::Unreadable);
                };
                let declared = declaration(region, datacenter, [cores, memory, bandwidth])
                    .ok_or(Problem::Unreadable)?;
                once(&mut self.node, Node::new(id, key, operator, declared))
            }
            ["namespace", id, name, operator] => {
                let (namespace, operator) = namespace_of(id, operator)?;
                let named = Named::new(namespace, name.parse().map_err(|_| Problem::Unreadable)?);
                once(&mut self.claim, Claim::new(named, operator))
            }
            ["namespace", id, name] => {
                let (Ok(id), Ok(name)) = (id.parse(), name.parse()) else {
                    return Err(Problem::Unreadable);
                };
                once(&mut self.keeps, Named::new(NamespaceId::new(id), name))
            }
            ["leave", id, operator] => once(&mut self.leave, namespace_of(id, operator)?),
            ["feed", operator, id, keys] => once(&mut self.feed, fed(operator, id, Some(keys))?),
            ["unfeed", operator, id] => once(&mut self.feed, fed(operator, id, None)?),
            ["region", operator, serial] => {
                let (Ok(operator), Ok(serial)) = (operator.parse(), serial.parse()) else {
                    return Err(Problem::Unreadable);
                };
                once(&mut self.region, (operator, serial))
            }
            ["requirements", serial, rest @ ..] => {
                let serial = serial.parse().map_err(|_| Problem::Unreadable)?;
                once(
                    &mut self.requirements,
                    requirements(serial, rest).ok_or(Problem::Unreadable)?,
                )
            }
            ["listen", id, serial, at, transport, operator] => {
                let (Some(node), Ok(serial), Some(at), Some(transport), Ok(operator)) = (
                    id.parse().ok(),
                    serial.parse(),
                    addr(at),
                    key(transport),
                    operator.parse::<Principal>(),
                ) else {
                    return Err(Problem::Unreadable);
                };
                let listening = Listening::new(node, serial, Peer::new(at, transport));
                once(&mut self.listen, (listening, operator))
            }
            ["entry", id, at, transport] => {
                let (Some(node), Some(at), Some(transport)) =
                    (id.parse().ok(), addr(at), key(transport))
                else {
                    return Err(Problem::Unreadable);
                };
                match self.entries.insert(node, Peer::new(at, transport)) {
                    Some(_) => Err(Problem::SameNode(node)),
                    None => Ok(()),
                }
            }
            ["epoch", n] => {
                let n = n.parse().map_err(|_| Problem::Unreadable)?;
                match self.epoch.replace(Epoch::new(n)) {
                    Some(_) => Err(Problem::SecondEpoch),
                    None => Ok(()),
                }
            }
            ["member", fields @ ..] => self.seats.take(fields),
            ["endorsement", id, signature] => {
                endorsement_line(&mut self.endorsements, id, signature)
            }
            ["vouch", id, signature] => endorsement_line(&mut self.vouches, id, signature),
            ["signature", signature] => {
                let signature = signature.parse().map_err(|_| Problem::Unreadable)?;
                once(&mut self.signature, signature)
            }
            _ => Err(Problem::Unknown(Form::Registration)),
        }
    }

    /// The registration the lines make.
    fn finish(self) -> Result<Registration, RegistrationError> {
        let Self {
            registry,
            shard,
            operator,
            node,
            claim,
            keeps,
            leave,
            feed,
            region,
            requirements,
            listen,
            entries,
            epoch,
            seats,
            endorsements,
            vouches,
            signature,
        } = self;
        let registry = registry.ok_or(RegistrationError::NoRegistry)?;
        if region.is_none() && !entries.is_empty() {
            return Err(RegistrationError::Stray);
        }
        let bare = seats == Seats::default() && epoch.is_none() && vouches.is_empty();
        let entry = match (shard, operator, node, claim, region, requirements, listen) {
            (Some(shard), None, None, None, None, None, None) => match (leave, feed) {
                (Some(leave), None) if bare => Entry::Leave {
                    leave: Leave::new(shard, leave.0),
                    operator: leave.1,
                    signature,
                },
                // Only a grant needs the operator's word: a withdrawal
                // takes nothing from the namespace.
                (None, Some(feed))
                    if bare && (matches!(feed.grant(), Grant::Into(_)) || signature.is_none()) =>
                {
                    Entry::Feed {
                        feeding: Feeding::new(shard, feed),
                        signature,
                    }
                }
                (Some(_), _) | (_, Some(_)) => return Err(RegistrationError::Stray),
                (None, None) => committee_entry(shard, epoch, seats, vouches, keeps)?,
            },
            _ if leave.is_some() || feed.is_some() || keeps.is_some() => {
                return Err(RegistrationError::Stray);
            }
            (None, Some(key), None, None, None, None, None) => Entry::Operator {
                key,
                vouches,
                signature,
            },
            (None, None, None, None, None, Some(requirements), None) => Entry::Requirements {
                requirements,
                vouches,
            },
            (None, None, Some(_), None, None, None, None)
            | (None, None, None, Some(_), None, None, None)
            | (None, None, None, None, Some(_), None, None)
            | (None, None, None, None, None, None, Some(_))
                if !vouches.is_empty() =>
            {
                return Err(RegistrationError::Vouched);
            }
            (None, None, Some(node), None, None, None, None) => Entry::Node { node, signature },
            (None, None, None, Some(claim), None, None, None) => Entry::Claim { claim, signature },
            (None, None, None, None, Some((operator, serial)), None, None) => Entry::Region {
                region: Region::new(operator, serial, entries).ok_or(RegistrationError::Entries)?,
                signature,
            },
            (None, None, None, None, None, None, Some((listening, operator))) => Entry::Listen {
                listening,
                operator,
                signature,
            },
            (None, None, None, None, None, None, None) => return Err(RegistrationError::NoSubject),
            _ => return Err(RegistrationError::Subjects),
        };
        Ok(Registration {
            registry,
            entry,
            endorsements,
        })
    }
}

/// The charter the lines record of `shard`, decided by the `seats` from
/// its first epoch on, which `epoch` may say: the registry's committee
/// `vouches` for it, and it keeps the namespace it `keeps`, if any.
fn committee_entry(
    shard: ShardId,
    epoch: Option<Epoch>,
    seats: Seats,
    vouches: BTreeMap<NodeId, Signature>,
    keeps: Option<Named>,
) -> Result<Entry, RegistrationError> {
    let (committee, peers) = seats.finish()?;
    // The seats name every member's peer, and no one else's.
    let epoch = epoch.unwrap_or(Epoch::FIRST);
    let first =
        Change::new(epoch, committee, peers).ok_or(RegistrationError::Committee(Unfit::Empty))?;
    let charter = Charter::new(shard, first).ok_or(RegistrationError::Later(epoch))?;
    let charter = match keeps {
        Some(namespace) => charter.keeping(namespace),
        None => charter,
    };
    Ok(Entry::Charter { charter, vouches })
}

/// The namespace `id` and the operator `operator` of a line.
fn namespace_of(id: &str, operator: &str) -> Result<(NamespaceId, Principal), Problem> {
    let (Ok(id), Ok(operator)) = (id.parse(), operator.parse::<Principal>()) else {
        return Err(Problem::Unreadable);
    };
    Ok((NamespaceId::new(id), operator))
}

/// The feed of `operator` from namespace `id` into `keys`, or withdrawn
/// if there are none.
fn fed(operator: &str, id: &str, keys: Option<&str>) -> Result<Feed, Problem> {
    let (namespace, operator) = namespace_of(id, operator)?;
    Ok(match keys {
        Some(keys) => Feed::new(operator, namespace, span(keys).ok_or(Problem::Unreadable)?),
        None => Feed::withdrawn(operator, namespace),
    })
}

/// Takes `value` into `slot`, which no line filled before.
fn once<T>(slot: &mut Option<T>, value: T) -> Result<(), Problem> {
    match slot.replace(value) {
        Some(_) => Err(Problem::SecondSubject),
        None => Ok(()),
    }
}

impl Registration {
    /// Reads a registration.
    ///
    /// # Errors
    ///
    /// When `text` is not a valid registration.
    pub fn parse(text: &str) -> Result<Self, RegistrationError> {
        let mut draft = Draft::default();
        read_lines(text, |words| draft.line(words))
            .map_err(|(line, problem)| RegistrationError::Line { line, problem })?;
        draft.finish()
    }

    /// The shard that keeps the registry.
    #[must_use]
    pub const fn registry(&self) -> ShardId {
        self.registry
    }

    /// The shard it registers, if it registers one.
    #[must_use]
    pub const fn shard(&self) -> Option<ShardId> {
        match &self.entry {
            Entry::Charter { charter, .. } => Some(charter.shard()),
            Entry::Leave { leave, .. } => Some(leave.shard()),
            Entry::Feed { feeding, .. } => Some(feeding.shard()),
            Entry::Operator { .. }
            | Entry::Node { .. }
            | Entry::Claim { .. }
            | Entry::Region { .. }
            | Entry::Listen { .. }
            | Entry::Requirements { .. } => None,
        }
    }

    /// The `endorsement` line of the node of `credentials`, whose replica
    /// of the shard it registers is `replica`: its consent as a member of
    /// the shard's committee. None when it registers no shard.
    ///
    /// A charter takes the key the node is enrolled under, which vouches
    /// for the one the charter says it votes with; a leave and a feed take
    /// the one it votes with today.
    ///
    /// # Errors
    ///
    /// When the committee does not hold the node: the first, of a charter,
    /// or that of the epoch the replica decides in; and when the replica
    /// does not go on from the committee a charter names.
    pub fn endorse(
        &self,
        replica: &BftReplica,
        credentials: &Credentials,
    ) -> Option<Result<String, Unendorsed>> {
        let countersigned = match &self.entry {
            Entry::Charter { charter, .. } => {
                let signature = chartered(charter, replica, credentials);
                return Some(signature.map(|signed| endorsement(credentials.node(), &signed)));
            }
            Entry::Leave { leave, .. } => replica.countersign(|domain| leave.statement(domain)),
            Entry::Feed { feeding, .. } => replica.countersign(|domain| feeding.statement(domain)),
            Entry::Operator { .. }
            | Entry::Node { .. }
            | Entry::Claim { .. }
            | Entry::Region { .. }
            | Entry::Listen { .. }
            | Entry::Requirements { .. } => return None,
        };
        let line = countersigned.map(|(signer, signature)| endorsement(signer, &signature));
        Some(line.map_err(Into::into))
    }

    /// The `vouch` line of `replica`, a replica of the registry: its
    /// consent as a member of the registry's committee, which a charter,
    /// an operator and requirements need, and nothing else does.
    ///
    /// # Errors
    ///
    /// When the replica is not a member of the committee of the epoch it
    /// decides in.
    pub fn vouch(&self, replica: &BftReplica) -> Option<Result<String, Rejection>> {
        let countersigned = match &self.entry {
            Entry::Charter { charter, .. } => {
                replica.countersign(|domain| charter.statement(domain))
            }
            Entry::Operator { key, .. } => {
                replica.countersign(|domain| OperatorCertificate::statement(key, domain))
            }
            Entry::Requirements { requirements, .. } => {
                replica.countersign(|domain| requirements.statement(domain))
            }
            Entry::Node { .. }
            | Entry::Claim { .. }
            | Entry::Leave { .. }
            | Entry::Feed { .. }
            | Entry::Region { .. }
            | Entry::Listen { .. } => return None,
        };
        Some(countersigned.map(|(signer, signature)| vouch(signer, &signature)))
    }

    /// What the operator it names signs for it, if it needs the
    /// operator's `signature`: in the registry's domain, or, for a feed,
    /// in its shard's, as `domain_of` gives each. The operator signs it
    /// apart from any node, with `oleaph operator sign`.
    #[must_use]
    pub fn statement(&self, domain_of: impl Fn(ShardId) -> Option<Domain>) -> Option<Vec<u8>> {
        let registry = || domain_of(self.registry);
        match &self.entry {
            Entry::Operator { key, .. } => {
                registry().map(|domain| OperatorCertificate::statement(key, domain))
            }
            Entry::Node { node, .. } => registry().map(|domain| node.statement(domain)),
            Entry::Claim { claim, .. } => registry().map(|domain| claim.statement(domain)),
            Entry::Leave { leave, .. } => registry().map(|domain| leave.statement(domain)),
            Entry::Region { region, .. } => registry().map(|domain| region.statement(domain)),
            Entry::Listen { listening, .. } => registry().map(|domain| listening.statement(domain)),
            Entry::Feed { feeding, .. } => match feeding.feed().grant() {
                Grant::Into(_) => {
                    domain_of(feeding.shard()).map(|domain| feeding.statement(domain))
                }
                Grant::Withdrawn | _ => None,
            },
            Entry::Charter { .. } | Entry::Requirements { .. } => None,
        }
    }

    /// The mutation it makes, with the signatures it holds, for the
    /// registry to check.
    ///
    /// # Errors
    ///
    /// [`RegistrationError::Unsigned`] when it names an operator, a node,
    /// a namespace, a leave or a region without the operator's signature.
    pub fn mutation(self) -> Result<Mutation, RegistrationError> {
        let endorsements = self.endorsements;
        Ok(match self.entry {
            Entry::Charter { charter, vouches } => Mutation::Charter(CharterCertificate::new(
                charter,
                Signatures::new(vouches),
                Signatures::new(endorsements),
            )),
            Entry::Operator {
                key,
                vouches,
                signature,
            } => Mutation::Operator(OperatorCertificate::new(
                key,
                Signatures::new(vouches),
                signature.ok_or(RegistrationError::Unsigned)?,
            )),
            Entry::Node { node, signature } => Mutation::Node(NodeCertificate::new(
                node,
                signature.ok_or(RegistrationError::Unsigned)?,
            )),
            Entry::Claim { claim, signature } => Mutation::Claim(ClaimCertificate::new(
                claim,
                signature.ok_or(RegistrationError::Unsigned)?,
            )),
            Entry::Leave {
                leave, signature, ..
            } => Mutation::Leave(LeaveCertificate::new(
                leave,
                Signatures::new(endorsements),
                signature.ok_or(RegistrationError::Unsigned)?,
            )),
            Entry::Feed { feeding, signature } => {
                let signature = match feeding.feed().grant() {
                    Grant::Into(_) => Some(signature.ok_or(RegistrationError::Unsigned)?),
                    Grant::Withdrawn | _ => None,
                };
                Mutation::Feed(FeedingCertificate::new(
                    feeding,
                    Signatures::new(endorsements),
                    signature,
                ))
            }
            Entry::Region { region, signature } => Mutation::Locate(RegionCertificate::new(
                region,
                signature.ok_or(RegistrationError::Unsigned)?,
            )),
            Entry::Listen {
                listening,
                signature,
                ..
            } => Mutation::Listen(ListeningCertificate::new(
                listening,
                signature.ok_or(RegistrationError::Unsigned)?,
            )),
            Entry::Requirements {
                requirements,
                vouches,
            } => Mutation::Require(RequirementsCertificate::new(
                requirements,
                Signatures::new(vouches),
            )),
        })
    }
}

/// The signature of the node of `credentials` on `charter`, a member of
/// its first committee whose replica of the shard, `replica`, goes on from
/// that committee.
fn chartered(
    charter: &Charter,
    replica: &BftReplica,
    credentials: &Credentials,
) -> Result<Signature, Unendorsed> {
    let (node, first) = (credentials.node(), charter.vouchers());
    if first.committee().key(node).is_none() {
        return Err(Rejection::Stranger(node).into());
    }
    let since = replica.successions(Epoch::FIRST, usize::MAX);
    let went = since.is_ok_and(|since| {
        let went = Succession::chain(&first, Epoch::FIRST, &since);
        went.is_ok_and(|(_, today)| today == replica.vouchers())
    });
    if went {
        Ok(credentials.sign(&charter.statement(first.domain())))
    } else {
        Err(Unendorsed::Other(charter.shard()))
    }
}

/// The line that adds `signer`'s vouch `signature` to a registration.
fn vouch(signer: NodeId, signature: &Signature) -> String {
    format!("vouch {} {signature}", signer.get())
}

/// What an operator declares of a node: its `region` and `datacenter`,
/// and its cores, memory in GiB and bandwidth in Mbit/s, as `numbers`.
fn declaration(region: &str, datacenter: &str, numbers: [&str; 3]) -> Option<Declaration> {
    let [cores, memory, bandwidth] = numbers;
    let place = Place::new(region.parse().ok()?, datacenter.parse().ok()?);
    let capacity = Capacity::new(
        cores.parse().ok()?,
        memory.parse().ok()?,
        bandwidth.parse().ok()?,
    );
    Some(Declaration::new(place, capacity))
}

/// The `serial`th requirements, from the words after the serial: the
/// least cores, memory in GiB and bandwidth in Mbit/s, the shares of a
/// region and a data center, the lapses' margin, least turns and stop,
/// and, if given, the ceiling a shard splits above and the term of a
/// committee's keys.
fn requirements(serial: u64, words: &[&str]) -> Option<Requirements> {
    let [
        cores,
        memory,
        bandwidth,
        region,
        datacenter,
        margin,
        least,
        stop,
        rest @ ..,
    ] = words
    else {
        return None;
    };
    let least_capacity = Capacity::new(
        cores.parse().ok()?,
        memory.parse().ok()?,
        bandwidth.parse().ok()?,
    );
    let lapses = Lapses::new(
        margin.parse().ok()?,
        least.parse().ok()?,
        stop.parse().ok()?,
    )?;
    let requirements = Requirements::new(
        serial,
        least_capacity,
        region.parse().ok()?,
        datacenter.parse().ok()?,
        lapses,
    );
    Some(match rest {
        [] => requirements,
        [ceiling] => requirements.splitting_above(ceiling.parse().ok()?),
        [ceiling, term] => requirements
            .splitting_above(ceiling.parse().ok()?)
            .renewing_after(term.parse().ok()?),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use oleaph_bft::Epoch;
    use std::sync::OnceLock;

    use oleaph_crypto::{DualKey, DualSecret, DualSignature, KeyPurpose, NodeSecret};
    use oleaph_meta::global::{Mutation, Term};
    use oleaph_shard::ShardId;

    use super::{Registration, RegistrationError, vouch};
    use oleaph_charter::{Form, Problem};

    fn secret(id: u8) -> NodeSecret {
        NodeSecret::from_seed([id; 32])
    }

    /// The operator's secret, apart from any node.
    fn operator_secret() -> DualSecret {
        DualSecret::from_seed([9; 32])
    }

    /// The operator's key.
    fn operator_key() -> DualKey {
        operator_secret().public()
    }

    /// A signature by the operator, of nothing the tests check: SLH-DSA
    /// signs slowly, so it signs once.
    fn operator_signature() -> &'static DualSignature {
        static SIGNATURE: OnceLock<DualSignature> = OnceLock::new();
        SIGNATURE.get_or_init(|| operator_secret().sign(b"x"))
    }

    /// The member line of node `id`, run by `operator`.
    fn member(id: u8, operator: &str) -> String {
        let transport = secret(id).public_key(KeyPurpose::Transport);
        let consensus = secret(id).public_key(KeyPurpose::Enrolment);
        format!("member {id} 127.0.0.1:700{id} {transport} {consensus} {operator}")
    }

    /// A signature line of `kind` by node `id`.
    fn signed(kind: &str, id: u8) -> String {
        let signature = secret(id).signing_key(KeyPurpose::Enrolment).sign(b"x");
        format!("{kind} {id} {signature}")
    }

    #[test]
    fn a_registration_without_an_epoch_charters_its_shard() {
        let text = format!(
            "# shard forty\nregistry 90\nshard 40\n{}\n{}\n{}\n{}\n",
            member(1, "alice"),
            member(2, "bob"),
            signed("endorsement", 1),
            signed("vouch", 3)
        );
        let registration = Registration::parse(&text).unwrap();
        assert_eq!(registration.registry(), ShardId::new(90), "registry");
        assert_eq!(registration.shard(), Some(ShardId::new(40)), "shard");
        let Mutation::Charter(certificate) = registration.mutation().unwrap() else {
            panic!("a charter")
        };
        assert_eq!(certificate.charter().shard(), ShardId::new(40), "its shard");
        assert_eq!(
            certificate.charter().first().committee().size(),
            2,
            "its members"
        );
        assert_ne!(
            certificate.by_meta(),
            certificate.by_members(),
            "each side's signatures"
        );
        let zero = text.replace("shard 40\n", "shard 40\nepoch 0\n");
        assert!(
            matches!(
                Registration::parse(&zero).unwrap().mutation().unwrap(),
                Mutation::Charter(_)
            ),
            "epoch 0 is the charter's"
        );
        assert_eq!(certificate.charter().namespace(), None, "no namespace");
        let keeping = text.replace("shard 40\n", "shard 40\nnamespace 7 ledger\n");
        let Mutation::Charter(kept) = Registration::parse(&keeping).unwrap().mutation().unwrap()
        else {
            panic!("a charter")
        };
        let namespace = kept.charter().namespace().unwrap();
        assert_eq!(
            (namespace.id().get(), namespace.name().as_str()),
            (7, "ledger"),
            "the namespace it keeps"
        );
    }

    #[test]
    fn a_registration_records_no_later_epoch() {
        let text = format!(
            "registry 90\nshard 40\nepoch 2\n{}\n{}\n",
            member(1, "alice"),
            signed("endorsement", 1)
        );
        // The committee's consent does not show that it made the change.
        assert_eq!(
            Registration::parse(&text),
            Err(RegistrationError::Later(Epoch::new(2)))
        );
    }

    #[test]
    fn a_registration_names_its_registry_shard_and_members() {
        let member = member(1, "alice");
        for (text, error) in [
            (format!("shard 40\n{member}"), RegistrationError::NoRegistry),
            (
                format!("registry 90\n{member}"),
                RegistrationError::NoSubject,
            ),
            (
                "registry 90\nshard 40\n".to_owned(),
                RegistrationError::Committee(oleaph_bft::Unfit::Empty),
            ),
            (
                format!("registry 90\nshard 40\nepoch 1\nepoch 2\n{member}"),
                RegistrationError::Line {
                    line: 4,
                    problem: Problem::SecondEpoch,
                },
            ),
            (
                format!("registry 90\nregistry 91\nshard 40\n{member}"),
                RegistrationError::Line {
                    line: 2,
                    problem: Problem::SecondShard,
                },
            ),
            (
                format!("registry 90\nshard 40\nepoch x\n{member}"),
                RegistrationError::Line {
                    line: 3,
                    problem: Problem::Unreadable,
                },
            ),
            (
                format!("registry 90\nshard 40\nprove\n{member}"),
                RegistrationError::Line {
                    line: 3,
                    problem: Problem::Unknown(Form::Registration),
                },
            ),
        ] {
            assert_eq!(Registration::parse(&text), Err(error), "{text}");
        }
        let twice = format!(
            "registry 90\nshard 40\n{member}\n{}\n{}\n",
            signed("vouch", 1),
            signed("vouch", 1)
        );
        assert!(
            matches!(
                Registration::parse(&twice),
                Err(RegistrationError::Line {
                    line: 5,
                    problem: Problem::SameSigner(_),
                })
            ),
            "one vouch each"
        );
    }

    #[test]
    fn a_registration_sets_requirements_the_registry_vouches_for() {
        let text = format!(
            "registry 90\nrequirements 2 16 32 1000 faults 1 50 8 3\n{}\n",
            signed("vouch", 1)
        );
        let registration = Registration::parse(&text).unwrap();
        assert_eq!(registration.shard(), None, "no shard");
        let Mutation::Require(certificate) = registration.mutation().unwrap() else {
            panic!("requirements")
        };
        let set = certificate.requirements();
        assert_eq!(
            (
                set.serial(),
                set.least().to_string(),
                set.region().to_string(),
                set.datacenter().to_string(),
            ),
            (
                2,
                "16 cores, 32 GiB, 1000 Mbit/s".to_owned(),
                "faults".to_owned(),
                "1".to_owned()
            ),
            "what it requires"
        );
        let lapses = set.lapses();
        assert_eq!(
            (lapses.margin(), lapses.least(), lapses.stop()),
            (50, 8, 3),
            "when a member lapses"
        );
        assert_eq!(
            set.ceiling(),
            oleaph_shard::Ceiling::BFT,
            "the default ceiling"
        );
        assert_eq!(set.term(), Term::WEEK, "the default term");
        let splitting = format!(
            "registry 90\nrequirements 2 16 32 1000 faults 1 50 8 3 16MiB 12h\n{}\n",
            signed("vouch", 1)
        );
        let Mutation::Require(split) = Registration::parse(&splitting).unwrap().mutation().unwrap()
        else {
            panic!("requirements")
        };
        assert_eq!(
            split.requirements().ceiling().bytes().get(),
            16 << 20,
            "16 MiB"
        );
        assert_eq!(split.requirements().term(), "12h".parse().unwrap());
        for unreadable in [
            "requirements 2 16 32 1000 faults 1 50 8",
            "requirements 2 16 32 1000 faults 1 50 8 3 0MiB",
            "requirements 2 16 32 1000 faults 1 50 8 3 16",
            "requirements 2 16 32 1000 faults 1 50 8 3 4 5",
            "requirements 2 16 32 1000 faults 1 50 8 3 16MiB 12",
            "requirements 2 16 32 1000 faults 1 50 8 3 16MiB 12h 1",
            "requirements two 16 32 1000 faults 1 50 8 3",
            "requirements 2 16 32 1000 some 1 50 8 3",
            "requirements 2 16 32 1000 faults 0 50 8 3",
            "requirements 2 16 32 1000 faults 1 101 8 3",
            "requirements 2 16 32 1000 faults 1 50 8 0",
            "requirements 2 -16 32 1000 faults 1 50 8 3",
        ] {
            assert_eq!(
                Registration::parse(&format!("registry 90\n{unreadable}\n")),
                Err(RegistrationError::Line {
                    line: 2,
                    problem: Problem::Unreadable,
                }),
                "{unreadable}"
            );
        }
        let consensus = secret(4).public_key(KeyPurpose::Enrolment);
        let principal = operator_key().principal();
        for (extra, error) in [
            (
                format!("node 4 {consensus} {principal} tokyo tokyo-1 8 32 1000"),
                RegistrationError::Subjects,
            ),
            (format!("leave 5 {principal}"), RegistrationError::Stray),
            (
                "requirements 3 16 32 1000 faults 1 50 8 3".to_owned(),
                RegistrationError::Line {
                    line: 4,
                    problem: Problem::SecondSubject,
                },
            ),
        ] {
            assert_eq!(
                Registration::parse(&format!("{text}{extra}\n")),
                Err(error),
                "{extra}"
            );
        }
    }

    #[test]
    fn a_registration_says_where_a_node_listens() {
        let transport = secret(5).public_key(KeyPurpose::Transport);
        let principal = operator_key().principal();
        let line = format!("listen 5 2 127.0.0.1:7005 {transport} {principal}");
        let signature = operator_signature();
        let text = format!("registry 90\n{line}\nsignature {signature}\n");
        let Mutation::Listen(_) = Registration::parse(&text).unwrap().mutation().unwrap() else {
            panic!("where a node listens")
        };
        assert_eq!(
            Registration::parse(&format!("registry 90\n{line}\n"))
                .unwrap()
                .mutation(),
            Err(RegistrationError::Unsigned),
            "without its operator"
        );
        assert_eq!(
            Registration::parse(&format!("{text}{}\n", signed("vouch", 1))),
            Err(RegistrationError::Vouched),
            "no vouches"
        );
        for unreadable in [
            format!("listen 5 two 127.0.0.1:7005 {transport} {principal}"),
            format!("listen 5 2 nowhere {transport} {principal}"),
            format!("listen 5 2 127.0.0.1:7005 nokey {principal}"),
            format!("listen 5 2 127.0.0.1:7005 {transport} someone"),
        ] {
            assert_eq!(
                Registration::parse(&format!("registry 90\n{unreadable}\n")),
                Err(RegistrationError::Line {
                    line: 2,
                    problem: Problem::Unreadable,
                }),
                "{unreadable}"
            );
        }
    }

    #[test]
    fn a_node_s_declaration_must_read() {
        let consensus = secret(4).public_key(KeyPurpose::Enrolment);
        let principal = operator_key().principal();
        for undeclared in [
            "Tokyo tokyo-1 8 32 1000",
            "tokyo tokyo- 8 32 1000",
            "tokyo tokyo-1 eight 32 1000",
            "tokyo tokyo-1 8 32 -1",
            "tokyo tokyo-1 8 32",
        ] {
            let text = format!("registry 90\nnode 4 {consensus} {principal} {undeclared}\n");
            assert!(
                matches!(
                    Registration::parse(&text),
                    Err(RegistrationError::Line { line: 2, .. })
                ),
                "{undeclared}"
            );
        }
    }

    #[test]
    fn a_registration_admits_an_operator_or_records_a_node() {
        let operator = operator_key();
        let principal = operator.principal();
        let signature = operator_signature();
        let admission = format!(
            "registry 90\noperator {operator}\n{}\nsignature {signature}\n",
            signed("vouch", 1)
        );
        let registration = Registration::parse(&admission).unwrap();
        assert_eq!(registration.shard(), None, "no shard");
        let registry = oleaph_bft::Domain::new([90; 32]);
        assert_eq!(
            registration.statement(|_| Some(registry)),
            Some(oleaph_meta::global::OperatorCertificate::statement(
                &operator, registry
            )),
            "the operator signs its own key in the registry's domain"
        );
        let Mutation::Operator(admitted) = registration.mutation().unwrap() else {
            panic!("an operator")
        };
        assert_eq!(admitted.operator(), principal, "its operator");
        let unsigned = format!("registry 90\noperator {operator}\n");
        assert_eq!(
            Registration::parse(&unsigned).unwrap().mutation(),
            Err(RegistrationError::Unsigned),
            "without the operator"
        );

        let consensus = secret(4).public_key(KeyPurpose::Enrolment);
        let node = format!(
            "registry 90\nnode 4 {consensus} {principal} tokyo tokyo-1 8 32 1000\nsignature {signature}\n"
        );
        let Mutation::Node(certificate) = Registration::parse(&node).unwrap().mutation().unwrap()
        else {
            panic!("a node")
        };
        assert_eq!(
            (certificate.node().id(), certificate.node().operator()),
            (oleaph_raft::NodeId::new(4), principal),
            "its id and operator"
        );
        assert_eq!(
            certificate.node().declared().to_string(),
            "tokyo/tokyo-1, 8 cores, 32 GiB, 1000 Mbit/s",
            "what its operator declares"
        );
        for (text, error) in [
            (
                format!("{node}{}\n", signed("vouch", 1)),
                RegistrationError::Vouched,
            ),
            (format!("{node}shard 40\n"), RegistrationError::Subjects),
            (
                format!("{admission}node 4 {consensus} {principal} tokyo tokyo-1 8 32 1000\n"),
                RegistrationError::Subjects,
            ),
            (
                format!("{node}signature {signature}\n"),
                RegistrationError::Line {
                    line: 4,
                    problem: Problem::SecondSubject,
                },
            ),
            (
                format!("{admission}operator {operator}\n"),
                RegistrationError::Line {
                    line: 5,
                    problem: Problem::SecondSubject,
                },
            ),
            (
                "registry 90\nnode 4 nokey someone tokyo tokyo-1 8 32 1000\n".to_owned(),
                RegistrationError::Line {
                    line: 2,
                    problem: Problem::Unreadable,
                },
            ),
            (
                "registry 90\noperator nokey\n".to_owned(),
                RegistrationError::Line {
                    line: 2,
                    problem: Problem::Unreadable,
                },
            ),
            (
                "registry 90\nsignature nosig\n".to_owned(),
                RegistrationError::Line {
                    line: 2,
                    problem: Problem::Unreadable,
                },
            ),
        ] {
            assert_eq!(Registration::parse(&text), Err(error), "{text}");
        }
    }

    #[test]
    fn a_registration_claims_a_namespace_or_leaves_a_shard_its_word() {
        let operator = operator_key();
        let principal = operator.principal();
        let signature = operator_signature();
        let claim = format!("registry 90\nnamespace 3 logs {principal}\nsignature {signature}\n");
        let registration = Registration::parse(&claim).unwrap();
        assert_eq!(registration.shard(), None, "no shard");
        let Mutation::Claim(claimed) = registration.mutation().unwrap() else {
            panic!("a claim")
        };
        assert_eq!(
            (
                claimed.claim().namespace().id(),
                claimed.claim().namespace().name().as_str(),
                claimed.claim().operator()
            ),
            (oleaph_shard::NamespaceId::new(3), "logs", principal),
            "its namespace and operator"
        );

        let leave = format!(
            "registry 90\nshard 40\nleave 3 {principal}\n{}\nsignature {signature}\n",
            signed("endorsement", 1)
        );
        let leaving = Registration::parse(&leave).unwrap();
        assert_eq!(leaving.shard(), Some(ShardId::new(40)), "its shard");
        let Mutation::Leave(left) = leaving.mutation().unwrap() else {
            panic!("a leave")
        };
        assert_eq!(
            (left.leave().shard(), left.leave().namespace()),
            (ShardId::new(40), oleaph_shard::NamespaceId::new(3)),
            "its shard and namespace"
        );
        let unsigned = format!("registry 90\nshard 40\nleave 3 {principal}\n");
        assert_eq!(
            Registration::parse(&unsigned).unwrap().mutation(),
            Err(RegistrationError::Unsigned),
            "without the operator"
        );
        for (text, error) in [
            (
                format!("{claim}{}\n", signed("vouch", 1)),
                RegistrationError::Vouched,
            ),
            (
                format!("{leave}{}\n", signed("vouch", 1)),
                RegistrationError::Stray,
            ),
            (format!("{leave}epoch 1\n"), RegistrationError::Stray),
            (
                format!("{leave}{}\n", member(1, "alice")),
                RegistrationError::Stray,
            ),
            (
                format!("registry 90\nleave 3 {principal}\n"),
                RegistrationError::Stray,
            ),
            (
                format!("{claim}leave 3 {principal}\n"),
                RegistrationError::Stray,
            ),
            (format!("{claim}shard 40\n"), RegistrationError::Subjects),
            (
                format!("{claim}namespace 4 sink\n"),
                RegistrationError::Stray,
            ),
            (
                "registry 90\nnamespace x someone\n".to_owned(),
                RegistrationError::Line {
                    line: 2,
                    problem: Problem::Unreadable,
                },
            ),
            (
                "registry 90\nleave 3 someone\n".to_owned(),
                RegistrationError::Line {
                    line: 2,
                    problem: Problem::Unreadable,
                },
            ),
        ] {
            assert_eq!(Registration::parse(&text), Err(error), "{text}");
        }
    }

    #[test]
    fn a_registration_lets_a_node_feed_a_shard_on_its_committee_and_operator_s_word() {
        // The node that imports, by its caller's key.
        let principal = oleaph_crypto::Principal::of(&secret(4).public_key(KeyPurpose::Caller));
        let signature = operator_signature();
        let feed = format!(
            "registry 90\nshard 40\nfeed {principal} 3 a..m\n{}\n",
            signed("endorsement", 1)
        );
        assert_eq!(
            Registration::parse(&feed).unwrap().mutation(),
            Err(RegistrationError::Unsigned),
            "without the operator of the namespace"
        );
        let feed = format!("{feed}signature {signature}\n");
        let feeding = Registration::parse(&feed).unwrap();
        assert_eq!(feeding.shard(), Some(ShardId::new(40)), "its shard");
        let Mutation::Feed(certificate) = feeding.mutation().unwrap() else {
            panic!("a feed")
        };
        let keys = oleaph_storage::Span::new("a", oleaph_storage::End::Before(b"m".to_vec()));
        assert_eq!(
            (certificate.shard(), certificate.feed()),
            (
                ShardId::new(40),
                &oleaph_bft::Feed::new(principal, oleaph_shard::NamespaceId::new(3), keys.unwrap())
            ),
            "its shard and feed"
        );
        let unfeed = format!(
            "registry 90\nshard 40\nunfeed {principal} 3\n{}\n",
            signed("endorsement", 1)
        );
        let Mutation::Feed(withdrawal) = Registration::parse(&unfeed).unwrap().mutation().unwrap()
        else {
            panic!("a feed")
        };
        assert_eq!(
            withdrawal.feed(),
            &oleaph_bft::Feed::withdrawn(principal, oleaph_shard::NamespaceId::new(3)),
            "withdrawn"
        );
        let leave = format!("leave 3 {principal}\n");
        for (text, error) in [
            (
                format!("{unfeed}signature {signature}\n"),
                RegistrationError::Stray,
            ),
            (
                format!("{feed}{}\n", signed("vouch", 1)),
                RegistrationError::Stray,
            ),
            (format!("{feed}epoch 1\n"), RegistrationError::Stray),
            (
                format!("{feed}{}\n", member(1, "alice")),
                RegistrationError::Stray,
            ),
            (
                format!("{feed}signature {signature}\n"),
                RegistrationError::Line {
                    line: 6,
                    problem: Problem::SecondSubject,
                },
            ),
            (format!("{feed}{leave}"), RegistrationError::Stray),
            (
                format!("registry 90\nfeed {principal} 3 a..\n"),
                RegistrationError::Stray,
            ),
            (
                format!("registry 90\nshard 40\nfeed {principal} 3 m..a\n"),
                RegistrationError::Line {
                    line: 3,
                    problem: Problem::Unreadable,
                },
            ),
            (
                "registry 90\nfeed someone 3 a..\n".to_owned(),
                RegistrationError::Line {
                    line: 2,
                    problem: Problem::Unreadable,
                },
            ),
        ] {
            assert_eq!(Registration::parse(&text), Err(error), "{text}");
        }
    }

    #[test]
    fn a_feed_s_operator_signs_it_in_its_shard_s_domain() {
        let principal = oleaph_crypto::Principal::of(&secret(4).public_key(KeyPurpose::Caller));
        let signature = operator_signature();
        let feed =
            format!("registry 90\nshard 40\nfeed {principal} 3 a..m\nsignature {signature}\n");
        let feeding = Registration::parse(&feed).unwrap();
        let shard = oleaph_bft::Domain::new([40; 32]);
        let domain = |id: ShardId| (id == ShardId::new(40)).then_some(shard);
        let Mutation::Feed(granted) = feeding.clone().mutation().unwrap() else {
            panic!("a feed")
        };
        assert_eq!(
            feeding.statement(domain),
            Some(granted.feeding().statement(shard)),
            "the operator signs it in its shard's domain"
        );
        assert_eq!(
            feeding.statement(|_| None),
            None,
            "nothing to sign in an unknown shard"
        );
        let unfeed = format!("registry 90\nshard 40\nunfeed {principal} 3\n");
        assert_eq!(
            Registration::parse(&unfeed).unwrap().statement(domain),
            None,
            "a withdrawal needs no operator"
        );
    }

    /// The entry line of node `id`.
    fn entry(id: u8) -> String {
        let transport = secret(id).public_key(KeyPurpose::Transport);
        let port = u16::from(id).checked_add(7100).unwrap();
        format!("entry {id} 127.0.0.1:{port} {transport}")
    }

    #[test]
    fn a_registration_says_where_an_operator_s_region_meta_listens() {
        let operator = operator_key();
        let principal = operator.principal();
        let signature = operator_signature();
        let head = format!("registry 90\nregion {principal} 2\n");
        let region = format!("{head}{}\n{}\nsignature {signature}\n", entry(1), entry(2));
        let registration = Registration::parse(&region).unwrap();
        assert_eq!(registration.shard(), None, "no shard");
        let Mutation::Locate(located) = registration.mutation().unwrap() else {
            panic!("a region")
        };
        let said = located.region();
        assert_eq!(
            (said.operator(), said.serial()),
            (principal, 2),
            "its operator and serial"
        );
        assert_eq!(
            said.entries()
                .iter()
                .map(|(node, peer)| (node.get(), peer.addr().to_string()))
                .collect::<Vec<_>>(),
            [
                (1, "127.0.0.1:7101".to_owned()),
                (2, "127.0.0.1:7102".to_owned())
            ],
            "its entries"
        );
        assert_eq!(
            Registration::parse(&format!("{head}{}\n", entry(1)))
                .unwrap()
                .mutation(),
            Err(RegistrationError::Unsigned),
            "without the operator"
        );
        let many = (1..=17).map(entry).collect::<Vec<_>>().join("\n");
        for (text, error) in [
            (head.clone(), RegistrationError::Entries),
            (format!("{head}{many}\n"), RegistrationError::Entries),
            (
                format!("{region}{}\n", signed("vouch", 1)),
                RegistrationError::Vouched,
            ),
            (format!("{region}shard 40\n"), RegistrationError::Subjects),
            (
                format!("{region}namespace 4 sink\n"),
                RegistrationError::Stray,
            ),
            (
                format!(
                    "registry 90\nshard 40\n{}\n{}\n",
                    member(1, "alice"),
                    entry(1)
                ),
                RegistrationError::Stray,
            ),
            (
                format!("{head}{}\n{}\n", entry(1), entry(1)),
                RegistrationError::Line {
                    line: 4,
                    problem: Problem::SameNode(oleaph_raft::NodeId::new(1)),
                },
            ),
            (
                format!("{head}region {principal} 3\n"),
                RegistrationError::Line {
                    line: 3,
                    problem: Problem::SecondSubject,
                },
            ),
            (
                "registry 90\nregion someone 1\n".to_owned(),
                RegistrationError::Line {
                    line: 2,
                    problem: Problem::Unreadable,
                },
            ),
            (
                "registry 90\nentry 1 nowhere nokey\n".to_owned(),
                RegistrationError::Line {
                    line: 2,
                    problem: Problem::Unreadable,
                },
            ),
        ] {
            assert_eq!(Registration::parse(&text), Err(error), "{text}");
        }
    }

    #[test]
    fn a_vouch_line_reads_back() {
        let line = signed("vouch", 1);
        let signature = line.rsplit(' ').next().unwrap().parse().unwrap();
        assert_eq!(vouch(oleaph_raft::NodeId::new(1), &signature), line);
    }
}
