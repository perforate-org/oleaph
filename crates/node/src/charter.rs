//! A BFT shard's charter: the static file that names the shard and the
//! committee that decides it, the same on every member.
//!
//! ```text
//! # a comment
//! shard <id>
//! namespace <id> <name>
//! member <id> <addr> <transport key> <consensus key> <operator>
//! writer <principal>
//! controller <principal>
//! callers classical
//! ic-root-key <mainnet or DER in hex>
//! pace <milliseconds>
//! ```
//!
//! A charter with a `registry` line charters the global meta shard: the
//! shard keeps the registry of every BFT shard's committee, and takes
//! only the changes its rules allow (see [`crate::registration`]), not
//! data. Every member must read the same line.
//!
//! A charter with a `namespace` line makes a Byzantine fault tolerant
//! namespace of that id and name, which the shard holds all of; a member
//! that holds a replica of the meta shard records it there, so that
//! clients find it. The meta shard takes the ids only if it never handed
//! them out, so pick them above the ones in use. Without the line, the
//! shard is a shard of the default namespace that no client is routed to.
//!
//! A charter with `writer` lines lets only those principals write to the
//! shard, each in the text form the Internet Computer gives them
//! (`oleaph key` prints the node's own); without one, whoever signs
//! writes. Every member must read the same writers, as it reads the same
//! committee, or the members decide the same blocks and apply them apart.
//!
//! A charter with `controller` lines lets those principals, and no others,
//! control the shard's apps: change what is installed, whether or not they
//! write its data. Its committee amends who they are. Without one, no one
//! changes what is installed until the committee names a controller.
//!
//! Callers sign with keys that stand against a quantum computer, such as
//! the composite `oleaph key` prints, and every key of a caller's chain
//! of delegations must: a classical key, as Ed25519 or ECDSA, could be
//! forged once there is one. A charter with a `callers classical` line
//! lets callers sign with classical keys too, as browsers and wallets
//! sign today.
//!
//! A charter with an `ic-root-key` line, which needs `callers classical`,
//! trusts the Internet Computer whose root key it names (`mainnet`, or a
//! local replica's DER in hex as `dfx ping` shows it), so that callers
//! who sign in with Internet Identity write: their delegations start at a
//! canister's key, which that root key vouches for, and the canister and
//! the session keys sign classically. Without one, only callers' own keys
//! count. Every member must read the same lines, as it reads the same
//! writers.
//!
//! A charter with a `pace` line has the committee's ranks take turns
//! that many milliseconds apart, instead of [`Pace::DEFAULT`]: what a
//! silent or late proposer costs. Members close to each other take a
//! shorter one. The shards its splits make keep it.
//!
//! Keys are as `oleaph key` prints them. An operator is one word, and no
//! operator runs two members: a committee tolerates a third of its
//! members failing only when they fail apart.
//!
//! A shard starts on proven grounds: it decides its part of a transaction
//! across shards only on proof of how the transaction stands elsewhere,
//! from shards whose committees its terms name as peers. Its committee
//! amends the terms as other shards are chartered and namespaces are let
//! mix; see [`crate::charter::amendment`].
//!
//! A charter names the shard's first committee, and stays the same
//! however the committee changes: the committee decides each change, with
//! where its new members are, and a node learns the committee of today
//! from what was decided. A node that joins a later committee starts with
//! the same charter, though it is not a member of the first: the members
//! show it how the committees changed, and hand it the state.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use oleaph_bft::dag::{Cadence, Config, Member};
use oleaph_bft::{
    Change, Committee, Domain, Epoch, Ledger, Pace, Setting, Terms, Unfit, Vouchers, Writers,
};
use oleaph_crypto::ic::RootKey;
use oleaph_crypto::{
    Callers, KeyPurpose, NodeSecret, Principal, Signature, SigningKey, Trust, VerifyingKey,
};
use oleaph_meta::global::{Listings, Registry, Standing};
use oleaph_meta::{Chartered, NamespaceName};
use oleaph_net::{BftReplica, Birth, Quic, Tidings, Wiring};
use oleaph_raft::{NodeId, Peer};
use oleaph_shard::{NamespaceId, Shard, ShardId, ShardState};
use oleaph_storage::KvState;

use crate::NodeError;
use crate::args::{addr, key, node_id};

pub mod amendment;
pub mod anchors;
pub mod proposal;

/// This node's replicas of BFT shards, by shard.
pub type Committees = BTreeMap<ShardId, Arc<BftReplica>>;

/// A BFT shard and its committee, as its charter names them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Charter {
    shard: ShardId,
    keeps: Keeps,
    namespace: Option<(NamespaceId, NamespaceName)>,
    first: Change,
    writers: Writers,
    controllers: BTreeSet<Principal>,
    trust: Trust,
    pace: Pace,
}

/// What is wrong with a charter.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum CharterError {
    /// One line is wrong.
    #[error("line {line}: {problem}")]
    Line {
        /// Its number, from 1.
        line: usize,
        /// What is wrong with it.
        problem: Problem,
    },
    /// No line names the shard.
    #[error("no `shard <id>` line")]
    NoShard,
    /// The members make no committee: no line names one, or two vote
    /// with the same key.
    #[error("the members make no committee: {0}")]
    Committee(#[from] Unfit),
    /// The node's secret derives other keys than the charter lists for it.
    #[error("the charter lists other keys for {0} than its secret derives")]
    OtherKeys(NodeId),
    /// An `ic-root-key` line without `callers classical`: Internet
    /// Identity signs with classical keys.
    #[error("an `ic-root-key` line needs `callers classical`: Internet Identity signs classically")]
    RootKeyWithoutClassical,
}

/// What is wrong with one line of a charter, a
/// [proposal] or an [amendment].
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Problem {
    /// A line the file does not take.
    #[error("expected {0}")]
    Unknown(Form),
    /// A line whose fields do not read.
    #[error("cannot read it")]
    Unreadable,
    /// A second shard line.
    #[error("the file names one shard")]
    SecondShard,
    /// A second namespace line.
    #[error("a charter names one namespace")]
    SecondNamespace,
    /// A second epoch line.
    #[error("a proposal names one epoch")]
    SecondEpoch,
    /// A second serial line.
    #[error("an amendment names one serial")]
    SecondSerial,
    /// A second setting.
    #[error("an amendment makes one setting")]
    SecondSetting,
    /// A member named twice.
    #[error("{0} is a member already")]
    SameNode(NodeId),
    /// An operator that runs a member already.
    #[error("{0} runs a member already")]
    SameOperator(String),
    /// A node that endorsed already.
    #[error("{0} endorsed already")]
    SameSigner(NodeId),
    /// A writer named twice.
    #[error("{0} is a writer already")]
    SameWriter(Principal),
    /// A controller named twice.
    #[error("{0} is a controller already")]
    SameController(Principal),
    /// A second `ic-root-key` line.
    #[error("a charter names one Internet Computer")]
    SecondRootKey,
    /// A second `pace` line.
    #[error("a charter names one pace")]
    SecondPace,
    /// A second `callers` line.
    #[error("a charter says once which callers it trusts")]
    SecondCallers,
    /// A second line naming what a registration records, or its
    /// operator's signature.
    #[error("a registration records one thing, with one signature of its operator")]
    SecondSubject,
    /// A second `registry` line.
    #[error("a charter says once that its shard keeps the registry")]
    SecondRegistry,
}

/// What a BFT shard keeps: data its writers write as they please, or the
/// registry of the global meta shard, which takes only the changes its
/// rules allow.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum Keeps {
    /// Data, as its writers write it.
    #[default]
    Data,
    /// The registry: the shard is the global meta shard.
    Registry,
}

/// A kind of file that names a BFT shard's committee, by the lines it
/// takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Form {
    /// A [`Charter`].
    Charter,
    /// A [proposal](crate::charter::proposal::Proposal).
    Proposal,
    /// An [amendment](crate::charter::amendment::AmendmentFile).
    Amendment,
    /// A [registration](crate::registration::Registration).
    Registration,
}

impl std::fmt::Display for Form {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Charter => {
                "`shard <id>`, `registry`, `namespace <id> <name>`, \
                 `member <id> <addr> <transport key> <consensus key> <operator>`, \
                 `writer <principal>`, `controller <principal>`, `callers classical`, \
                 `ic-root-key <mainnet or DER in hex>` or `pace <milliseconds>`"
            }
            Self::Proposal => {
                "`shard <id>`, `epoch <n>`, \
                 `member <id> <addr> <transport key> <consensus key> <operator>` or \
                 `endorsement <id> <signature>`"
            }
            Self::Registration => {
                "`registry <id>`, `shard <id>`, `operator <key>`, \
                 `node <id> <consensus key> <operator>`, \
                 `namespace <id> <name> [<operator>]`, `leave <namespace id> <operator>`, \
                 `region <operator> <serial>`, `entry <id> <addr> <transport key>`, `epoch <n>`, \
                 `member <id> <addr> <transport key> <consensus key> <operator>`, \
                 `endorsement <id> <signature>`, `vouch <id> <signature>` or \
                 `signature <signature>`"
            }
            Self::Amendment => {
                "`shard <id>`, `serial <n>`, `prove`, `mix <namespace id>`, \
                 `peer <shard id> <domain>`, `follow <registry id>`, \
                 `control <principal>`, `relinquish <principal>`, \
                 `voter <id> <consensus key>` or \
                 `endorsement <id> <signature>`"
            }
        })
    }
}

/// Reads `text` one line at a time into `line`, which takes a line's
/// words, past comments and blank lines. Returns the first problem, with
/// the number of its line, from 1.
pub(crate) fn read_lines(
    text: &str,
    mut line: impl FnMut(&[&str]) -> Result<(), Problem>,
) -> Result<(), (usize, Problem)> {
    text.lines().enumerate().try_for_each(|(index, text)| {
        let content = text.split('#').next().unwrap_or_default();
        let words: Vec<&str> = content.split_whitespace().collect();
        if words.is_empty() {
            return Ok(());
        }
        line(&words).map_err(|problem| (index.saturating_add(1), problem))
    })
}

/// Takes the shard `id` names into `shard`, which a line named none in
/// before.
pub(crate) fn shard_line(shard: &mut Option<ShardId>, id: &str) -> Result<(), Problem> {
    let id = id.parse().map_err(|_| Problem::Unreadable)?;
    match shard.replace(ShardId::new(id)) {
        Some(_) => Err(Problem::SecondShard),
        None => Ok(()),
    }
}

/// Takes the endorsement of node `id`, whose signature `signature` spells,
/// into `endorsements`, which held none of it before.
pub(crate) fn endorsement_line(
    endorsements: &mut BTreeMap<NodeId, Signature>,
    id: &str,
    signature: &str,
) -> Result<(), Problem> {
    let signer = node_id(id).ok_or(Problem::Unreadable)?;
    let signature = signature.parse().map_err(|_| Problem::Unreadable)?;
    match endorsements.insert(signer, signature) {
        Some(_) => Err(Problem::SameSigner(signer)),
        None => Ok(()),
    }
}

/// The line that adds `signer`'s endorsement `signature` to a file.
pub(crate) fn endorsement(signer: NodeId, signature: &Signature) -> String {
    format!("endorsement {} {signature}", signer.get())
}

/// The members that `member` lines name, each run by its own operator.
#[derive(Debug, Default)]
pub(crate) struct Seats {
    voters: BTreeMap<NodeId, VerifyingKey>,
    peers: BTreeMap<NodeId, Peer>,
    operators: BTreeSet<String>,
}

impl Seats {
    /// Takes in the fields of a `member` line:
    /// `<id> <addr> <transport key> <consensus key> <operator>`.
    pub(crate) fn take(&mut self, fields: &[&str]) -> Result<(), Problem> {
        let [id, at, transport, consensus, operator] = fields else {
            return Err(Problem::Unreadable);
        };
        let (Some(node), Some(at), Some(transport), Some(consensus)) =
            (node_id(id), addr(at), key(transport), key(consensus))
        else {
            return Err(Problem::Unreadable);
        };
        if self.peers.contains_key(&node) {
            return Err(Problem::SameNode(node));
        }
        if !self.operators.insert((*operator).to_owned()) {
            return Err(Problem::SameOperator((*operator).to_owned()));
        }
        drop(self.voters.insert(node, consensus));
        drop(self.peers.insert(node, Peer::new(at, transport)));
        Ok(())
    }

    /// Whether no `member` line named anyone.
    pub(crate) fn is_empty(&self) -> bool {
        self.peers.is_empty()
    }

    /// The committee of the members, and where each is.
    pub(crate) fn finish(self) -> Result<(Committee, BTreeMap<NodeId, Peer>), Unfit> {
        Ok((Committee::new(self.voters)?, self.peers))
    }
}

/// The lines of a charter read so far.
#[derive(Default)]
struct Draft {
    shard: Option<ShardId>,
    keeps: Option<Keeps>,
    namespace: Option<(NamespaceId, NamespaceName)>,
    seats: Seats,
    writers: BTreeSet<Principal>,
    controllers: BTreeSet<Principal>,
    root_key: Option<RootKey>,
    callers: Option<Callers>,
    pace: Option<Pace>,
}

impl Draft {
    /// Takes in one line.
    fn line(&mut self, words: &[&str]) -> Result<(), Problem> {
        match words {
            ["shard", id] => shard_line(&mut self.shard, id),
            ["registry"] => match self.keeps.replace(Keeps::Registry) {
                Some(_) => Err(Problem::SecondRegistry),
                None => Ok(()),
            },
            ["namespace", id, name] => {
                let id = id.parse().map_err(|_| Problem::Unreadable)?;
                let name = name.parse().map_err(|_| Problem::Unreadable)?;
                match self.namespace.replace((NamespaceId::new(id), name)) {
                    Some(_) => Err(Problem::SecondNamespace),
                    None => Ok(()),
                }
            }
            ["member", fields @ ..] => self.seats.take(fields),
            ["writer", principal] => {
                let principal = principal.parse().map_err(|_| Problem::Unreadable)?;
                if self.writers.insert(principal) {
                    Ok(())
                } else {
                    Err(Problem::SameWriter(principal))
                }
            }
            ["controller", principal] => {
                let principal = principal.parse().map_err(|_| Problem::Unreadable)?;
                if self.controllers.insert(principal) {
                    Ok(())
                } else {
                    Err(Problem::SameController(principal))
                }
            }
            ["ic-root-key", key] => {
                let key = key.parse().map_err(|_| Problem::Unreadable)?;
                match self.root_key.replace(key) {
                    Some(_) => Err(Problem::SecondRootKey),
                    None => Ok(()),
                }
            }
            ["callers", "classical"] => match self.callers.replace(Callers::AnyAlgorithm) {
                Some(_) => Err(Problem::SecondCallers),
                None => Ok(()),
            },
            ["pace", millis] => {
                let millis = millis.parse().map_err(|_| Problem::Unreadable)?;
                let pace = Pace::new(Duration::from_millis(millis));
                match self.pace.replace(pace) {
                    Some(_) => Err(Problem::SecondPace),
                    None => Ok(()),
                }
            }
            _ => Err(Problem::Unknown(Form::Charter)),
        }
    }

    /// The charter the lines make.
    fn finish(self) -> Result<Charter, CharterError> {
        let shard = self.shard.ok_or(CharterError::NoShard)?;
        let (committee, peers) = self.seats.finish()?;
        // The seats name every member's peer, and no one else's.
        let first = Change::new(Epoch::FIRST, committee, peers)
            .ok_or(CharterError::Committee(Unfit::Empty))?;
        let writers = if self.writers.is_empty() {
            Writers::Anyone
        } else {
            Writers::Only(self.writers)
        };
        let callers = self.callers.unwrap_or_default();
        let trust = match self.root_key {
            Some(root) if callers == Callers::AnyAlgorithm => Trust::internet_computer(root),
            Some(_) => return Err(CharterError::RootKeyWithoutClassical),
            None => Trust::keys_only().with(callers),
        };
        Ok(Charter {
            shard,
            keeps: self.keeps.unwrap_or_default(),
            namespace: self.namespace,
            first,
            writers,
            controllers: self.controllers,
            trust,
            pace: self.pace.unwrap_or_default(),
        })
    }
}

impl Charter {
    /// Reads a charter.
    ///
    /// # Errors
    ///
    /// When `text` is not a valid charter.
    pub fn parse(text: &str) -> Result<Self, CharterError> {
        let mut draft = Draft::default();
        read_lines(text, |words| draft.line(words))
            .map_err(|(line, problem)| CharterError::Line { line, problem })?;
        draft.finish()
    }

    /// The charter in the file `path`.
    ///
    /// # Errors
    ///
    /// When the file cannot be read, or the charter is wrong.
    pub fn read(path: &Path) -> Result<Self, NodeError> {
        let text = std::fs::read_to_string(path)?;
        Self::parse(&text).map_err(|error| NodeError::Charter {
            path: path.to_owned(),
            error,
        })
    }

    /// The shard.
    #[must_use]
    pub const fn shard(&self) -> ShardId {
        self.shard
    }

    /// Where the shard stands at first: with the committee the charter
    /// names, and where its members listen.
    #[must_use]
    pub fn standing(&self) -> Standing {
        let vouchers = Vouchers::first(self.shard, &self.first);
        Standing::new(self.first.epoch(), vouchers, self.first.peers().clone())
    }

    /// The namespace the shard holds all of, and its name, if the charter
    /// names one.
    #[must_use]
    pub const fn namespace(&self) -> Option<&(NamespaceId, NamespaceName)> {
        self.namespace.as_ref()
    }

    /// What the shard keeps.
    #[must_use]
    pub const fn keeps(&self) -> Keeps {
        self.keeps
    }

    /// The namespace the shard holds all of, for the meta shard to
    /// record, if the charter names one.
    #[must_use]
    pub fn chartered(&self) -> Option<Chartered> {
        let (namespace, name) = self.namespace.clone()?;
        let members = self.first.peers().keys().copied().collect();
        Some(Chartered::new(name, namespace, self.shard, members))
    }

    /// The committee that decides it.
    #[must_use]
    pub const fn committee(&self) -> &Committee {
        self.first.committee()
    }

    /// Where each member is reached, and its transport key.
    #[must_use]
    pub const fn peers(&self) -> &BTreeMap<NodeId, Peer> {
        self.first.peers()
    }

    /// Who may write to the shard.
    #[must_use]
    pub const fn writers(&self) -> &Writers {
        &self.writers
    }

    /// The terms the shard starts on: proven grounds, its apps controlled
    /// by whom the charter names.
    fn terms(&self) -> Terms {
        self.controllers
            .iter()
            .fold(Terms::first().with(Setting::Prove), |terms, controller| {
                terms.with(Setting::Control(*controller))
            })
    }

    /// What callers' chains are checked with.
    #[must_use]
    pub const fn trust(&self) -> &Trust {
        &self.trust
    }

    /// Seats node `node`, which `secret` signs for, at the shard: in the
    /// first committee if the charter names it, or else as one a later
    /// committee holds, or will.
    ///
    /// # Errors
    ///
    /// When the charter names the node under other keys than `secret`
    /// derives.
    pub fn seat(self, node: NodeId, secret: &NodeSecret) -> Result<Seat<'_>, CharterError> {
        let consensus = self.first.committee().key(node);
        let transport = self.first.peers().get(&node).map(Peer::key);
        let mine = consensus.is_none_or(|key| *key == secret.public_key(KeyPurpose::Consensus))
            && transport.is_none_or(|key| *key == secret.public_key(KeyPurpose::Transport));
        if mine {
            Ok(Seat {
                charter: self,
                node,
                secret,
            })
        } else {
            Err(CharterError::OtherKeys(node))
        }
    }
}

/// A node seated in a charter's committee under its own keys.
#[derive(Debug)]
pub struct Seat<'secret> {
    charter: Charter,
    node: NodeId,
    secret: &'secret NodeSecret,
}

impl Seat<'_> {
    /// Starts the node's replica of the shard, with its journal in `dir`,
    /// reaching the others through `quic`, and telling `tidings`
    /// what its heights did. A replica that ran before goes on from
    /// what its journal holds. Returns the replica, and what a replica of
    /// a shard its splits make starts like.
    ///
    /// # Errors
    ///
    /// When the journal cannot be opened, or the state it kept does not
    /// decode, or there is no Tokio runtime.
    pub fn start(
        self,
        dir: &Path,
        quic: Quic,
        tidings: Tidings,
    ) -> Result<(Arc<BftReplica>, Kin), NodeError> {
        let terms = self.charter.terms();
        let Charter {
            shard,
            keeps,
            namespace,
            first,
            writers,
            trust,
            pace,
            ..
        } = self.charter;
        let (committee, peers) = (first.committee().clone(), first.peers().clone());
        let (namespace, name) =
            namespace.map_or((NamespaceId::DEFAULT, None), |(id, name)| (id, Some(name)));
        let state = ShardState::new(Shard::whole(namespace, shard), KvState::default());
        let domain = Domain::of(shard, &committee);
        let key = self.secret.signing_key(KeyPurpose::Consensus);
        let kin = Kin {
            node: self.node,
            consensus: key.clone(),
            caller: self.secret.signing_key(KeyPurpose::Caller),
            writers: writers.clone(),
            trust: trust.clone(),
            name: name.clone(),
            quic: quic.clone(),
            tidings: tidings.clone(),
            pace,
        };
        let vouchers = Vouchers::new(committee, domain);
        let config = Config::new(self.node, key, vouchers, Epoch::FIRST)
            .led_by_all()
            .paced(Cadence::default());
        let ledger = Ledger::new(state).on(terms).writers(writers).trust(trust);
        let ledger = named(ledger, name.as_ref());
        let ledger = match keeps {
            Keeps::Data => ledger.listed(Arc::new(Listings::new())),
            Keeps::Registry => ledger.ruled(Arc::new(Registry::new(shard, &first))),
        };
        let member = open_member(dir, config, ledger, pace)?;
        let wiring = Wiring::new(quic, shard, kin.caller.clone(), tidings)?;
        Ok((wiring.start(member, peers, pace), kin))
    }
}

/// How a node starts its replicas of the shards a chartered shard's
/// splits make.
///
/// Each runs under the node's own keys, lets the same writers write,
/// trusts the same keys, is of the same namespace and follows the registry, reaches its committee
/// through the same transport, and hands on the shards its own splits
/// make in the same way.
#[derive(Debug, Clone)]
pub struct Kin {
    node: NodeId,
    consensus: SigningKey,
    caller: SigningKey,
    writers: Writers,
    trust: Trust,
    name: Option<NamespaceName>,
    quic: Quic,
    tidings: Tidings,
    pace: Pace,
}

impl Kin {
    /// Starts the node's replica of the shard `birth` names, with its
    /// journal in `dir`, reaching the members of its first committee at
    /// `peers`. A replica that ran before goes on from what its journal
    /// holds.
    ///
    /// # Errors
    ///
    /// When the registry listed no committee of the shard, or as
    /// [`Seat::start`].
    pub fn start(
        &self,
        birth: &Birth,
        dir: &Path,
        peers: BTreeMap<NodeId, Peer>,
    ) -> Result<Arc<BftReplica>, NodeError> {
        let parted = birth.parted().clone();
        let shard = parted.shard();
        let vouchers = parted
            .vouchers()
            .cloned()
            .ok_or(NodeError::Unlisted(shard))?;
        let ledger = Ledger::born(parted).map_err(std::io::Error::from)?;
        self.run(ledger, &vouchers, dir, peers)
    }

    /// Starts the node's replica of `shard`, which a split made while
    /// the node took the state of the shard it split from past the split,
    /// blank, with `vouchers` its first committee, whose members are at
    /// `peers`, and its journal in `dir`.
    ///
    /// It takes the state at a checkpoint that committee certified. A
    /// replica that ran before goes on from what its journal holds.
    ///
    /// # Errors
    ///
    /// As [`Seat::start`].
    pub fn adopt(
        &self,
        shard: ShardId,
        vouchers: &Vouchers,
        dir: &Path,
        peers: BTreeMap<NodeId, Peer>,
    ) -> Result<Arc<BftReplica>, NodeError> {
        self.run(Ledger::awaiting(shard), vouchers, dir, peers)
    }

    /// Starts the node's replica of the shard of `ledger`, from it, as its
    /// journal in `dir` goes on, deciding with the committee of
    /// `vouchers`, whose members are at `peers`.
    fn run(
        &self,
        ledger: Ledger,
        vouchers: &Vouchers,
        dir: &Path,
        peers: BTreeMap<NodeId, Peer>,
    ) -> Result<Arc<BftReplica>, NodeError> {
        let shard = ledger.shard().id();
        let key = self.consensus.clone();
        let config = Config::new(self.node, key, vouchers.clone(), Epoch::FIRST)
            .led_by_all()
            .paced(Cadence::default());
        let ledger = ledger
            .writers(self.writers.clone())
            .trust(self.trust.clone())
            .listed(Arc::new(Listings::new()));
        let ledger = named(ledger, self.name.as_ref());
        let member = open_member(dir, config, ledger, self.pace)?;
        let (quic, tidings) = (self.quic.clone(), self.tidings.clone());
        let wiring = Wiring::new(quic, shard, self.caller.clone(), tidings)?;
        Ok(wiring.start(member, peers, self.pace))
    }
}

/// `ledger`, of the namespace called `name` if the charter names one, which
/// the requests its apps' callers sign have to be to.
fn named(ledger: Ledger, name: Option<&NamespaceName>) -> Ledger {
    match name {
        Some(name) => ledger.named(name.as_str()),
        None => ledger,
    }
}

/// Opens the member of `config` that keeps its blocks and the states of
/// `ledger` in `dir`, and asks again for what does not come within
/// `pace`. A member writes the states of checkpoints behind what it
/// applies, so that it never stops to; one that ran before goes on from
/// what it kept, and tells its node again of the shards the heights it
/// applies anew split off.
fn open_member(
    dir: &Path,
    config: Config,
    ledger: Ledger,
    pace: Pace,
) -> oleaph_wal::Result<Member> {
    // @ael-label bft-journal-checksummed
    Member::open(
        dir,
        oleaph_wal::Options::default(),
        config,
        ledger,
        pace.rank(),
    )
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::time::Duration;

    use oleaph_bft::{Setting, Terms, Writers};
    use oleaph_crypto::ic::RootKey;
    use oleaph_crypto::{Callers, KeyPurpose, NodeSecret, Principal, Trust};
    use oleaph_meta::Chartered;
    use oleaph_raft::NodeId;
    use oleaph_shard::{NamespaceId, ShardId};

    use super::{Charter, CharterError, Form, Keeps, Pace, Problem, Unfit};

    fn secret(id: u8) -> NodeSecret {
        NodeSecret::from_seed([id; 32])
    }

    /// The member line of node `id`, run by `operator`.
    fn member(id: u8, operator: &str) -> String {
        let transport = secret(id).public_key(KeyPurpose::Transport);
        let consensus = secret(id).public_key(KeyPurpose::Consensus);
        format!("member {id} 127.0.0.1:700{id} {transport} {consensus} {operator}")
    }

    #[test]
    fn a_charter_names_its_shard_and_committee() {
        let text = format!(
            "# shard forty\nshard 40\n\n{}\n{}  # the second\n",
            member(1, "alice"),
            member(2, "bob")
        );
        let charter = Charter::parse(&text).unwrap();
        assert_eq!(charter.shard(), ShardId::new(40), "shard");
        assert_eq!(charter.chartered(), None, "no namespace");
        assert_eq!(charter.committee().size(), 2, "members");
        let peer = &charter.peers()[&NodeId::new(2)];
        assert_eq!(peer.addr().port(), 7002, "addr");
        assert_eq!(
            peer.key(),
            &secret(2).public_key(KeyPurpose::Transport),
            "transport key"
        );
        assert_eq!(
            charter.committee().key(NodeId::new(1)),
            Some(&secret(1).public_key(KeyPurpose::Consensus)),
            "consensus key"
        );
        let seated =
            |node, secret: &NodeSecret| charter.clone().seat(NodeId::new(node), secret).map(|_| ());
        assert_eq!(seated(1, &secret(1)), Ok(()), "seated");
        assert_eq!(
            seated(1, &secret(2)),
            Err(CharterError::OtherKeys(NodeId::new(1))),
            "another's secret"
        );
        assert_eq!(
            seated(3, &secret(3)),
            Ok(()),
            "one to join a later committee"
        );
        // One key of its own is not enough.
        let transport = secret(1).public_key(KeyPurpose::Transport);
        let consensus = secret(2).public_key(KeyPurpose::Consensus);
        let mixed = format!("shard 1\nmember 1 127.0.0.1:1 {transport} {consensus} a");
        assert_eq!(
            Charter::parse(&mixed)
                .unwrap()
                .seat(NodeId::new(1), &secret(1))
                .map(|_| ()),
            Err(CharterError::OtherKeys(NodeId::new(1))),
            "another's consensus key"
        );
    }

    #[test]
    fn a_charter_may_make_a_namespace() {
        let text = format!(
            "shard 40\nnamespace 7 ledger\n{}\n{}",
            member(2, "bob"),
            member(1, "alice")
        );
        let chartered = Charter::parse(&text).unwrap().chartered();
        let members = [NodeId::new(1), NodeId::new(2)].into();
        let expected = Chartered::new(
            "ledger".parse().unwrap(),
            NamespaceId::new(7),
            ShardId::new(40),
            members,
        );
        assert_eq!(chartered, Some(expected), "the namespace and its committee");
    }

    #[test]
    fn a_charter_may_keep_the_registry() {
        let data = format!("shard 90\n{}", member(1, "a"));
        assert_eq!(Charter::parse(&data).unwrap().keeps(), Keeps::Data, "data");
        let registry = format!("{data}\nregistry");
        assert_eq!(
            Charter::parse(&registry).unwrap().keeps(),
            Keeps::Registry,
            "the registry"
        );
        assert_eq!(
            Charter::parse(&format!("{registry}\nregistry")),
            Err(CharterError::Line {
                line: 4,
                problem: Problem::SecondRegistry,
            }),
            "once"
        );
    }

    #[test]
    fn a_charter_may_set_the_pace_of_its_ranks() {
        let data = format!("shard 1\n{}", member(1, "a"));
        assert_eq!(Charter::parse(&data).unwrap().pace, Pace::DEFAULT);
        let paced = format!("{data}\npace 40");
        assert_eq!(
            Charter::parse(&paced).unwrap().pace,
            Pace::new(Duration::from_millis(40))
        );
        assert_eq!(
            Charter::parse(&format!("{paced}\npace 50")),
            Err(CharterError::Line {
                line: 4,
                problem: Problem::SecondPace,
            }),
            "once"
        );
        assert_eq!(
            Charter::parse(&format!("{data}\npace fast")),
            Err(CharterError::Line {
                line: 3,
                problem: Problem::Unreadable,
            }),
        );
    }

    #[test]
    fn a_charter_may_trust_the_internet_computer() {
        let open = format!("shard 1\n{}", member(1, "a"));
        assert_eq!(
            Charter::parse(&open).unwrap().trust(),
            &Trust::keys_only(),
            "keys only, without the line"
        );
        let classical = format!("{open}\ncallers classical");
        assert_eq!(
            Charter::parse(&classical).unwrap().trust(),
            &Trust::keys_only().with(Callers::AnyAlgorithm),
            "classical keys too"
        );
        assert!(
            matches!(
                Charter::parse(&format!("{classical}\ncallers classical")),
                Err(CharterError::Line {
                    problem: Problem::SecondCallers,
                    ..
                })
            ),
            "callers twice"
        );
        assert_eq!(
            Charter::parse(&format!("{open}\nic-root-key mainnet")),
            Err(CharterError::RootKeyWithoutClassical),
            "Internet Identity signs classically"
        );
        let mainnet = format!("{classical}\nic-root-key mainnet");
        assert_eq!(
            Charter::parse(&mainnet).unwrap().trust(),
            &Trust::internet_computer(RootKey::mainnet()),
            "mainnet"
        );
        let local = format!("{classical}\nic-root-key {}", RootKey::mainnet());
        assert_eq!(
            Charter::parse(&local).unwrap().trust(),
            &Trust::internet_computer(RootKey::mainnet()),
            "in hex"
        );
        let twice = format!("{mainnet}\nic-root-key mainnet");
        assert!(
            matches!(
                Charter::parse(&twice),
                Err(CharterError::Line {
                    problem: Problem::SecondRootKey,
                    ..
                })
            ),
            "twice"
        );
        let garbled = format!("{open}\nic-root-key 00");
        assert!(
            matches!(
                Charter::parse(&garbled),
                Err(CharterError::Line {
                    problem: Problem::Unreadable,
                    ..
                })
            ),
            "not a key"
        );
    }

    #[test]
    fn an_unknown_line_names_the_lines_a_file_takes() {
        let charter = Problem::Unknown(Form::Charter).to_string();
        assert!(
            charter.contains("`ic-root-key <mainnet or DER in hex>`"),
            "{charter}"
        );
        assert!(charter.contains("`writer <principal>`"), "{charter}");
        let proposal = Problem::Unknown(Form::Proposal).to_string();
        assert!(
            proposal.contains("`endorsement <id> <signature>`"),
            "{proposal}"
        );
    }

    #[test]
    fn a_charter_may_name_who_controls_the_shard_s_apps() {
        let caller = |id: u8| Principal::of(&secret(id).public_key(KeyPurpose::Caller));
        let open = format!("shard 1\n{}", member(1, "a"));
        let proving = Terms::first().with(Setting::Prove);
        assert_eq!(Charter::parse(&open).unwrap().terms(), proving, "no one");
        let named = format!("{open}\ncontroller {}\ncontroller {}", caller(2), caller(1));
        let charter = Charter::parse(&named).unwrap();
        let expected = [1, 2].into_iter().fold(proving, |terms, id| {
            terms.with(Setting::Control(caller(id)))
        });
        assert_eq!(charter.terms(), expected, "both");
        assert_eq!(charter.writers(), &Writers::Anyone, "not writers alone");
    }

    #[test]
    fn a_charter_may_name_its_writers() {
        let caller = |id: u8| Principal::of(&secret(id).public_key(KeyPurpose::Caller));
        let open = format!("shard 1\n{}", member(1, "a"));
        assert_eq!(
            Charter::parse(&open).unwrap().writers(),
            &Writers::Anyone,
            "anyone, without a writer line"
        );
        let closed = format!("{open}\nwriter {}\nwriter {}", caller(2), caller(1));
        assert_eq!(
            Charter::parse(&closed).unwrap().writers(),
            &Writers::Only(BTreeSet::from([caller(1), caller(2)])),
            "those it names"
        );
    }

    #[test]
    fn a_bad_charter_says_what_is_wrong() {
        let line = |line, problem| Err(CharterError::Line { line, problem });
        let cases = [
            ("shard x".to_owned(), line(1, Problem::Unreadable)),
            ("shard 1\nshard 2".to_owned(), line(2, Problem::SecondShard)),
            (
                "keeper 1".to_owned(),
                line(1, Problem::Unknown(Form::Charter)),
            ),
            (
                "namespace 7".to_owned(),
                line(1, Problem::Unknown(Form::Charter)),
            ),
            (
                "namespace x ledger".to_owned(),
                line(1, Problem::Unreadable),
            ),
            (
                "namespace 7 Ledger".to_owned(),
                line(1, Problem::Unreadable),
            ),
            (
                "namespace 7 a\nnamespace 8 b".to_owned(),
                line(2, Problem::SecondNamespace),
            ),
            ("member 1 nowhere".to_owned(), line(1, Problem::Unreadable)),
            (
                format!("{}\n{}", member(1, "a"), member(1, "b")),
                line(2, Problem::SameNode(NodeId::new(1))),
            ),
            (
                format!("{}\n{}", member(1, "a"), member(2, "a")),
                line(2, Problem::SameOperator("a".to_owned())),
            ),
            ("writer aaaaa-ab".to_owned(), line(1, Problem::Unreadable)),
            (
                "writer 2vxsx-fae\nwriter 2vxsx-fae".to_owned(),
                line(2, Problem::SameWriter("2vxsx-fae".parse().unwrap())),
            ),
            (
                "controller aaaaa-ab".to_owned(),
                line(1, Problem::Unreadable),
            ),
            (
                "controller 2vxsx-fae\ncontroller 2vxsx-fae".to_owned(),
                line(2, Problem::SameController("2vxsx-fae".parse().unwrap())),
            ),
            (member(1, "a"), Err(CharterError::NoShard)),
            (
                "shard 1".to_owned(),
                Err(CharterError::Committee(Unfit::Empty)),
            ),
            (
                format!(
                    "shard 1\n{}\n{}",
                    member(1, "a"),
                    member(1, "b").replacen(
                        "member 1 127.0.0.1:7001",
                        "member 2 127.0.0.1:7002",
                        1
                    )
                ),
                Err(CharterError::Committee(Unfit::SharedKey(
                    NodeId::new(1),
                    NodeId::new(2),
                ))),
            ),
        ];
        for (text, expected) in cases {
            assert_eq!(Charter::parse(&text), expected, "{text}");
        }
    }
}
