//! A BFT shard's charter: the static file that names the shard and the
//! committee that decides it, the same on every member.
//!
//! ```text
//! # a comment
//! shard <id>
//! registry | shared <directory shard id> [<units each> <units more>] | steward <principal>
//! opener <principal>
//! names tagged
//! space <id> <name>
//! member <id> <addr> <transport key> <vote key> <operator>
//! writer <principal>
//! controller <principal>
//! callers classical
//! ic-root-key <mainnet or DER in hex>
//! pace <milliseconds>
//! keys files
//! archive <days>
//! restored <hash>
//! level <n>
//! ```
//!
//! A member's vote key is the one it votes with in the shard's first epoch,
//! as `oleaph key <dir> --vote <shard>` prints it on the member's node:
//! each epoch has others, which the committee agrees on by itself.
//!
//! A charter with a `registry` line charters the global meta shard: the
//! shard keeps the registry of every BFT shard's committee, and takes
//! only the changes its rules allow (see `oleaph-node`'s registrations), not
//! data. Every member must read the same line.
//!
//! A charter with a `shared` line charters a shard that many spaces
//! share, each with its own writers, as the directory of spaces that
//! the shard it names keeps places them there ([`oleaph_bft::Shared`]).
//! It may say how much they use of the shard in a second: so many units
//! each, and so many more for all of them together, where a write is a unit,
//! and one more for each KiB it is long. It may then say how much each
//! holds at most, as `32MiB`. Without, it is
//! [`Quota::DEFAULT`]. A write past that changes nothing. And then how much
//! all of them may hold together, as `128MiB`: from some way before that, the
//! directory opens the next elsewhere.
//! With a line `prepaid <principal> <credits> <credits> <days>` they pay for
//! the shard ahead, and that principal signs how much each paid
//! ([`oleaph_bft::Till`]): so many credits for each unit, and so many for
//! each GiB held for a second, where a space itself counts as
//! [`Prices::FRAME`] bytes. What it pays to hold what it holds for so
//! many days, each keeps aside, and only removes once it has no more. With
//! another `<days>` after that, one that used that up as well is erased, once
//! nobody pays for what it holds for that many days more; without, none is.
//! One with `steward` lines charters such a directory: anyone opens
//! spaces in it, on the shards those principals name
//! ([`Tenants`]). With `opener` lines too, only those principals open them,
//! for whomever they name: whom the spaces pay is one then, so that nobody
//! takes names and places for nothing. With a line `names tagged` a space goes
//! by the name it is opened by and a tag that no other ever has, so that no
//! name is one person's to take, nor another's once it is erased
//! ([`Naming`]). It is there from the start, or never. Neither takes `writer` lines, and
//! neither splits. Every member must read the same lines.
//!
//! A charter with a `space` line makes a Byzantine fault tolerant
//! space of that id and name, which the shard holds all of; a member
//! that holds a replica of the meta shard records it there, so that
//! clients find it. The meta shard takes the ids only if it never handed
//! them out, so pick them above the ones in use. Without the line, the
//! shard is a shard of the default space that no client is routed to.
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
//! A charter with a `keys files` line has the node keep the shard's keys
//! in files, and in memory only those that changed lately: for a shard
//! larger than its memory, at the price of reading the files. Without one,
//! it keeps all of them in memory. Each member may choose its own, and
//! change it as it starts again. The shards its splits make keep it.
//!
//! A charter with an `archive` line lets no member archive the shard with
//! more than that many days kept: what is erased from the shard is then gone
//! from the archives too, a day or so after them. A member whose node keeps
//! more does not start ([`Charter::check_archive`]). Members hold each other
//! to it no further than that: nobody sees what another keeps.
//! Without one, each member keeps as many as it likes.
//!
//! A charter with a `restored` line starts the shard from another's state at
//! a moment, which the file `<hash>.restored` beside the charter holds, as
//! `oleaph rewind` writes it from what a member of that shard archived. The
//! chunks of its large objects lie beside it too, in `<hash>.chunks`.
//! Each member that starts the shard needs the file, and makes its own if it
//! would believe no other: whoever rewinds to the same moment gets the
//! same hash. The shard has an id of its own, and terms, writers and
//! controllers as the charter says; what the other decided since stays
//! where it is.
//!
//! A charter with a `level` line starts the shard on that level: what it does
//! by it, every member's release must know. Without one it starts on the first,
//! so that members of every release read the charter alike. Its committee
//! raises it later, as each change of the committee may (see
//! `oleaph-node`'s proposals).
//!
//! Keys are as `oleaph key` prints them. An operator is one word, and no
//! operator runs two members: a committee tolerates a third of its
//! members failing only when they fail apart.
//!
//! A shard starts on proven grounds: it decides its part of a transaction
//! across shards only on proof of how the transaction stands elsewhere,
//! from shards whose committees its terms name as peers. Its committee
//! amends the terms as other shards are chartered and spaces are let
//! mix; see `oleaph-node`'s amendments.
//!
//! A charter names the shard's first committee, and stays the same
//! however the committee changes: the committee decides each change, with
//! where its new members are, and a node learns the committee of today
//! from what was decided. A node that joins a later committee starts with
//! the same charter, though it is not a member of the first: the members
//! show it how the committees changed, and hand it the state.

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};
use std::time::Duration;

use oleaph_bft::{
    Change, ChunkHash, Committee, Epoch, KeysIn, Pace, Prices, Quota, Setting, Shared, Slack,
    Terms, Till, Unfit, Vouchers, Writers,
};
use oleaph_consensus::{NodeId, Peer};
use oleaph_crypto::ic::RootKey;
use oleaph_crypto::{Callers, Principal, ResistantKey, Trust, VerifyingKey, from_hex};
use oleaph_levels::{Course, Heading, Level, Turn};
use oleaph_meta::global::Standing;
use oleaph_meta::tenants::{Naming, Tenants};
use oleaph_meta::{Chartered, SpaceName};
use oleaph_shard::{Ceiling, ShardId, SpaceId};

/// Why a charter's file did not read.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// The file could not be read.
    #[error("{}: {error}", path.display())]
    Io {
        /// The file.
        path: PathBuf,
        /// What went wrong.
        error: io::Error,
    },
    /// What it holds is no charter, or not one for who reads it.
    #[error("{}: {error}", path.display())]
    Charter {
        /// The file.
        path: PathBuf,
        /// What is wrong with it.
        error: CharterError,
    },
}

/// A BFT shard and its committee, as its charter names them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Charter {
    shard: ShardId,
    keeps: Keeps,
    space: Option<(SpaceId, SpaceName)>,
    first: Change,
    writers: Writers,
    controllers: BTreeSet<Principal>,
    trust: Trust,
    pace: Pace,
    keys_in: KeysIn,
    /// How many days a member's archive keeps at most, if that is said.
    archived: Option<NonZeroU32>,
    /// The name of the state it starts from, if that is another's.
    restored: Option<ChunkHash>,
    /// The level it starts on.
    level: Level,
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
    /// The charter lists another transport key for the node than its own.
    #[error("the charter lists another transport key for {0} than its secret derives")]
    OtherKeys(NodeId),
    /// An `ic-root-key` line without `callers classical`: Internet
    /// Identity signs with classical keys.
    #[error("an `ic-root-key` line needs `callers classical`: Internet Identity signs classically")]
    RootKeyWithoutClassical,
    /// `writer` lines for a shard whose own rules say who writes what.
    #[error("a shard many spaces share, or their directory, takes no `writer` line")]
    WritersOfShared,
    /// A `prepaid` line for a shard that no spaces share.
    #[error("a `prepaid` line needs a `shared <shard>` line: only spaces that share pay")]
    Unshared,
    /// `opener` lines for a shard that keeps no directory.
    #[error("an `opener` line needs a `steward` line: only a directory opens spaces")]
    OpenersOfNone,
    /// A `names` line for a shard that keeps no directory.
    #[error("a `names` line needs a `steward` line: only a directory names spaces")]
    NamesOfNone,
    /// The node's archive keeps more days than the charter lets it.
    #[error(
        "the charter lets an archive keep {most} days at most, and this node's keeps {kept}: \
         start it with `--archive-days {most}`, or fewer"
    )]
    KeptTooLong {
        /// How many days the charter lets it keep.
        most: NonZeroU32,
        /// How many it keeps.
        kept: NonZeroU32,
    },
}

/// What is wrong with one line of a charter, a proposal or an amendment.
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
    /// A second space line.
    #[error("a charter names one space")]
    SecondSpace,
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
    /// A second `keys` line.
    #[error("a charter says once where the keys are kept")]
    SecondKeys,
    /// A second `archive` line.
    #[error("a charter says once how long archives keep the shard")]
    SecondArchive,
    /// A second `level` line.
    #[error("the file says once which level the shard is on")]
    SecondLevel,
    /// A second `restored` line.
    #[error("a charter starts from one state")]
    SecondState,
    /// A second `callers` line.
    #[error("a charter says once which callers it trusts")]
    SecondCallers,
    /// A second line naming what a registration records, or its
    /// operator's signature.
    #[error("a registration records one thing, with one signature of its operator")]
    SecondSubject,
    /// A second line that says what the shard keeps.
    #[error("a charter says one thing its shard keeps")]
    SecondKeeping,
    /// A second `prepaid` line.
    #[error("a charter says once how its spaces pay")]
    SecondTill,
    /// A steward named twice.
    #[error("{0} is a steward already")]
    SameSteward(Principal),
    /// An opener named twice.
    #[error("{0} is an opener already")]
    SameOpener(Principal),
    /// A second `names` line.
    #[error("a charter says once what spaces are called")]
    SecondNames,
}

/// What a BFT shard keeps: data its writers write as they please, or
/// something that takes only the changes its rules allow.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum Keeps {
    /// Data, as its writers write it.
    #[default]
    Data,
    /// The registry: the shard is the global meta shard.
    Registry,
    /// The spaces that share the shard, as the directory in this other
    /// shard places them there.
    Shared(Shared),
    /// The directory of the spaces that share shards.
    Directory(Tenants),
}

/// A kind of file that names a BFT shard's committee, by the lines it
/// takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Form {
    /// A [`Charter`].
    Charter,
    /// A proposal.
    Proposal,
    /// An amendment.
    Amendment,
    /// A registration.
    Registration,
}

impl std::fmt::Display for Form {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Charter => {
                "`shard <id>`, `registry`, `shared <shard id> [<units each> <units more> [<size each> [<size>]]]`, \
                 `steward <principal>`, `opener <principal>`, \
                 `names tagged`, `space <id> <name>`, \
                 `member <id> <addr> <transport key> <vote key> <operator>`, \
                 `writer <principal>`, `controller <principal>`, `callers classical`, \
                 `ic-root-key <mainnet or DER in hex>`, `pace <milliseconds>`, \
                 `keys files`, `archive <days>`, `restored <hash>` or `level <n>`"
            }
            Self::Proposal => {
                "`shard <id>`, `epoch <n>`, `level raise|lower|settle|hold|resume`, \
                 `member <id> <addr> <transport key> <vote key> <operator>` or \
                 `endorsement <id> <signature>`"
            }
            Self::Registration => {
                "`registry <id>`, `shard <id>`, `operator <key>`, \
                 `node <id> <enrolment key> <operator>`, \
                 `space <id> <name> [<operator>]`, `leave <space id> <operator>`, \
                 `region <operator> <serial>`, `entry <id> <addr> <transport key>`, `epoch <n>`, \
                 `member <id> <addr> <transport key> <vote key> <operator>`, \
                 `endorsement <id> <signature>`, `vouch <id> <signature>` or \
                 `signature <signature>`"
            }
            Self::Amendment => {
                "`shard <id>`, `serial <n>`, `prove`, `mix <space id>`, \
                 `peer <shard id> <domain>`, `follow <registry id>`, \
                 `control <principal>`, `relinquish <principal>`, \
                 `voter <id> <vote key>` or \
                 `endorsement <id> <signature>`"
            }
        })
    }
}

/// Reads `text` one line at a time into `line`, which takes a line's
/// words, past comments and blank lines. Returns the first problem, with
/// the number of its line, from 1.
///
/// # Errors
///
/// The first problem `line` found.
pub fn read_lines(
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
///
/// # Errors
///
/// When `id` spells no shard, or `shard` holds one.
pub fn shard_line(shard: &mut Option<ShardId>, id: &str) -> Result<(), Problem> {
    match shard.replace(named_shard(id)?) {
        Some(_) => Err(Problem::SecondShard),
        None => Ok(()),
    }
}

/// The shard that `word` names.
fn named_shard(word: &str) -> Result<ShardId, Problem> {
    let id = word.parse().map_err(|_| Problem::Unreadable)?;
    Ok(ShardId::new(id))
}

/// What a namespace may use of a shared shard: `each` and `more` commands, and
/// of what it `holds` the most bytes, and the most in all.
fn quota_line(each: &str, more: &str, holds: &[&str]) -> Result<Quota, Problem> {
    let number = |word: &str| word.parse().map_err(|_| Problem::Unreadable);
    let bytes = |word: &str| {
        let bytes = word.parse::<Ceiling>().map_err(|_| Problem::Unreadable)?;
        Ok(bytes.bytes().get())
    };
    let used = Quota::new(number(each)?, number(more)?);
    Ok(match holds {
        [] => used,
        [most] => used.holding(bytes(most)?),
        [most, all, ..] => used.holding(bytes(most)?).holding_in_all(bytes(all)?),
    })
}

/// Takes how `word` says the level goes on into `turn`, which no line said
/// before.
///
/// # Errors
///
/// When `word` is no [`Turn`], or `turn` holds one.
pub fn turn_line(turn: &mut Option<Turn>, word: &str) -> Result<(), Problem> {
    let word = word.parse().map_err(|_| Problem::Unreadable)?;
    match turn.replace(word) {
        Some(_) => Err(Problem::SecondLevel),
        None => Ok(()),
    }
}

/// The members that `member` lines name, each run by its own operator.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Seats {
    voters: BTreeMap<NodeId, VerifyingKey>,
    peers: BTreeMap<NodeId, Peer>,
    operators: BTreeSet<String>,
}

impl Seats {
    /// Takes in the fields of a `member` line:
    /// `<id> <addr> <transport key> <vote key> <operator>`.
    ///
    /// # Errors
    ///
    /// When the fields do not read, or name a member or an operator named
    /// before.
    pub fn take(&mut self, fields: &[&str]) -> Result<(), Problem> {
        let [id, at, transport, consensus, operator] = fields else {
            return Err(Problem::Unreadable);
        };
        let (Some(node), Some(at), Some(transport), Some(consensus)) = (
            id.parse().ok(),
            at.parse().ok(),
            transport.parse().ok(),
            consensus.parse().ok(),
        ) else {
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

    /// The committee of the members, and where each is.
    ///
    /// # Errors
    ///
    /// When they make no committee.
    pub fn finish(self) -> Result<(Committee, BTreeMap<NodeId, Peer>), Unfit> {
        Ok((Committee::new(self.voters)?, self.peers))
    }
}

/// The lines of a charter read so far.
#[derive(Default)]
struct Draft {
    shard: Option<ShardId>,
    keeps: Option<Keeps>,
    space: Option<(SpaceId, SpaceName)>,
    seats: Seats,
    writers: BTreeSet<Principal>,
    controllers: BTreeSet<Principal>,
    root_key: Option<RootKey>,
    callers: Option<Callers>,
    pace: Option<Pace>,
    keys_in: Option<KeysIn>,
    archived: Option<NonZeroU32>,
    restored: Option<ChunkHash>,
    level: Option<Level>,
    till: Option<Till>,
    stewards: BTreeSet<Principal>,
    openers: BTreeSet<Principal>,
    naming: Option<Naming>,
}

impl Draft {
    /// Takes in one line.
    fn line(&mut self, words: &[&str]) -> Result<(), Problem> {
        match words {
            ["shard", id] => shard_line(&mut self.shard, id),
            ["registry"] => self.keep(Keeps::Registry),
            ["shared", directory] => self.keep(Keeps::Shared(Shared::new(named_shard(directory)?))),
            ["shared", directory, each, more, holds @ ..] if holds.len() < 3 => {
                let used = quota_line(each, more, holds)?;
                let shared = Shared::new(named_shard(directory)?);
                self.keep(Keeps::Shared(shared.on(used)))
            }
            ["prepaid", cashier, unit, held, days, grace @ ..] if grace.len() < 2 => {
                let cashier = cashier.parse().map_err(|_| Problem::Unreadable)?;
                let price = |word: &str| word.parse().map_err(|_| Problem::Unreadable);
                let days = days.parse().map_err(|_| Problem::Unreadable)?;
                let prices = Prices::new(price(unit)?, price(held)?, days);
                let till = Till::new(cashier, prices);
                let till = grace.iter().try_fold(till, |till, grace| {
                    let grace = grace.parse().map_err(|_| Problem::Unreadable)?;
                    Ok(till.erasing_after(grace))
                })?;
                match self.till.replace(till) {
                    Some(_) => Err(Problem::SecondTill),
                    None => Ok(()),
                }
            }
            ["steward", principal] => self.steward(principal),
            ["opener", principal] => name(&mut self.openers, principal, Problem::SameOpener),
            ["names", "tagged"] => match self.naming.replace(Naming::Tagged) {
                Some(_) => Err(Problem::SecondNames),
                None => Ok(()),
            },
            ["space", id, name] => {
                let id = id.parse().map_err(|_| Problem::Unreadable)?;
                let name = name.parse().map_err(|_| Problem::Unreadable)?;
                match self.space.replace((SpaceId::new(id), name)) {
                    Some(_) => Err(Problem::SecondSpace),
                    None => Ok(()),
                }
            }
            ["member", fields @ ..] => self.seats.take(fields),
            ["writer", principal] => name(&mut self.writers, principal, Problem::SameWriter),
            ["controller", principal] => {
                name(&mut self.controllers, principal, Problem::SameController)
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
            ["keys", "files"] => match self.keys_in.replace(KeysIn::Files(Slack::DEFAULT)) {
                Some(_) => Err(Problem::SecondKeys),
                None => Ok(()),
            },
            ["archive", days] => {
                let days = days.parse().map_err(|_| Problem::Unreadable)?;
                match self.archived.replace(days) {
                    Some(_) => Err(Problem::SecondArchive),
                    None => Ok(()),
                }
            }
            ["restored", hash] => {
                let hash = from_hex(hash).and_then(|hash| hash.try_into().ok());
                let hash = hash.map(ChunkHash::new).ok_or(Problem::Unreadable)?;
                match self.restored.replace(hash) {
                    Some(_) => Err(Problem::SecondState),
                    None => Ok(()),
                }
            }
            ["level", level] => {
                let level = level.parse().map_err(|_| Problem::Unreadable)?;
                let level = Level::new(level).ok_or(Problem::Unreadable)?;
                match self.level.replace(level) {
                    Some(_) => Err(Problem::SecondLevel),
                    None => Ok(()),
                }
            }
            _ => Err(Problem::Unknown(Form::Charter)),
        }
    }

    /// Takes in what the shard keeps, which no line said before.
    fn keep(&mut self, keeps: Keeps) -> Result<(), Problem> {
        match self.keeps.replace(keeps) {
            Some(_) => Err(Problem::SecondKeeping),
            None => Ok(()),
        }
    }

    /// Takes in a steward of the directory the shard keeps.
    fn steward(&mut self, principal: &str) -> Result<(), Problem> {
        if self.stewards.is_empty() {
            self.keep(Keeps::Directory(Tenants::new([])))?;
        }
        name(&mut self.stewards, principal, Problem::SameSteward)
    }

    /// The charter the lines make.
    fn finish(mut self) -> Result<Charter, CharterError> {
        let shard = self.shard.ok_or(CharterError::NoShard)?;
        let (committee, peers) = self.seats.finish()?;
        // The seats name every member's peer, and no one else's.
        let first = Change::new(Epoch::FIRST, committee, peers)
            .ok_or(CharterError::Committee(Unfit::Empty))?;
        let keeps = match (self.keeps.unwrap_or_default(), self.till) {
            (Keeps::Directory(_), None) => {
                let openers = only(std::mem::take(&mut self.openers));
                let naming = self.naming.take().unwrap_or_default();
                let tenants = Tenants::new(self.stewards).opened_by(openers);
                Keeps::Directory(tenants.called(naming))
            }
            (keeps, None) => keeps,
            (Keeps::Shared(rules), Some(till)) => Keeps::Shared(rules.paid_at(till)),
            (Keeps::Data | Keeps::Registry | Keeps::Directory(_), Some(_)) => {
                return Err(CharterError::Unshared);
            }
        };
        if !self.openers.is_empty() {
            return Err(CharterError::OpenersOfNone);
        }
        if self.naming.is_some() {
            return Err(CharterError::NamesOfNone);
        }
        let ruled = matches!(keeps, Keeps::Shared(_) | Keeps::Directory(_));
        if ruled && !self.writers.is_empty() {
            return Err(CharterError::WritersOfShared);
        }
        let writers = only(self.writers);
        let callers = self.callers.unwrap_or_default();
        let trust = match self.root_key {
            Some(root) if callers == Callers::AnyAlgorithm => Trust::internet_computer(root),
            Some(_) => return Err(CharterError::RootKeyWithoutClassical),
            None => Trust::keys_only().with(callers),
        };
        Ok(Charter {
            shard,
            keeps,
            space: self.space,
            first,
            writers,
            controllers: self.controllers,
            trust,
            pace: self.pace.unwrap_or_default(),
            keys_in: self.keys_in.unwrap_or_default(),
            archived: self.archived,
            restored: self.restored,
            level: self.level.unwrap_or(Level::FIRST),
        })
    }
}

/// Adds to `named` the principal that a line names; it is the problem `twice`
/// when one did before.
fn name(
    named: &mut BTreeSet<Principal>,
    principal: &str,
    twice: fn(Principal) -> Problem,
) -> Result<(), Problem> {
    let principal = principal.parse().map_err(|_| Problem::Unreadable)?;
    if named.insert(principal) {
        Ok(())
    } else {
        Err(twice(principal))
    }
}

/// Those that lines name, or anyone, when none names any.
fn only(named: BTreeSet<Principal>) -> Writers {
    if named.is_empty() {
        Writers::Anyone
    } else {
        Writers::Only(named)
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
    pub fn read(path: &Path) -> Result<Self, Error> {
        let text = std::fs::read_to_string(path).map_err(|error| Error::Io {
            path: path.to_owned(),
            error,
        })?;
        Self::parse(&text).map_err(|error| Error::Charter {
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
        Standing::new(vouchers, self.first.peers().clone())
    }

    /// The space the shard holds all of, and its name, if the charter
    /// names one.
    #[must_use]
    pub const fn space(&self) -> Option<&(SpaceId, SpaceName)> {
        self.space.as_ref()
    }

    /// What the shard keeps.
    #[must_use]
    pub const fn keeps(&self) -> &Keeps {
        &self.keeps
    }

    /// The space the shard holds all of, for the meta shard to
    /// record, if the charter names one.
    #[must_use]
    pub fn chartered(&self) -> Option<Chartered> {
        let (space, name) = self.space.clone()?;
        let members = self.first.peers().keys().copied().collect();
        Some(Chartered::new(name, space, self.shard, members))
    }

    /// Where each member is reached, and its transport key.
    #[must_use]
    const fn peers(&self) -> &BTreeMap<NodeId, Peer> {
        self.first.peers()
    }

    /// Who may write to the shard.
    #[must_use]
    pub const fn writers(&self) -> &Writers {
        &self.writers
    }

    /// The terms the shard starts on: proven grounds, its apps controlled
    /// by whom the charter names, and the level that it names.
    ///
    /// A shard many spaces share follows their directory, once it
    /// believes the directory's committee. A directory follows itself, as it
    /// acts on what its shards prove.
    #[must_use]
    pub fn terms(&self) -> Terms {
        let first = Terms::first()
            .on(Heading::new(Course::settled_on(self.level)))
            .with(Setting::Prove);
        let terms = self.controllers.iter().fold(first, |terms, controller| {
            terms.with(Setting::Control(*controller))
        });
        match &self.keeps {
            Keeps::Shared(rules) => terms.with(Setting::Follow(rules.directory())),
            Keeps::Directory(_) => {
                let own = Vouchers::first(self.shard, &self.first);
                terms
                    .with(Setting::Peer(self.shard, SpaceId::DEFAULT, own))
                    .with(Setting::Follow(self.shard))
            }
            Keeps::Data | Keeps::Registry => terms,
        }
    }

    /// The hash of the state the shard starts from, when that is another's.
    #[must_use]
    pub const fn restored(&self) -> Option<ChunkHash> {
        self.restored
    }

    /// What callers' chains are checked with.
    #[must_use]
    pub const fn trust(&self) -> &Trust {
        &self.trust
    }

    /// The change that makes the committee it names the shard's first.
    #[must_use]
    pub const fn first(&self) -> &Change {
        &self.first
    }

    /// How far apart the committee's ranks take turns.
    #[must_use]
    pub const fn pace(&self) -> Pace {
        self.pace
    }

    /// Where the node keeps the shard's keys.
    #[must_use]
    pub const fn keys_in(&self) -> KeysIn {
        self.keys_in
    }

    /// Checks that an archive that keeps `kept` days may keep the shard.
    ///
    /// # Errors
    ///
    /// When the charter lets none keep that many.
    pub fn check_archive(&self, kept: NonZeroU32) -> Result<(), CharterError> {
        match self.archived {
            Some(most) if kept > most => Err(CharterError::KeptTooLong { most, kept }),
            Some(_) | None => Ok(()),
        }
    }

    /// Checks that the others reach node `node` by `transport` at the
    /// shard: they do reach one the charter does not name, which a later
    /// committee holds, or will.
    ///
    /// # Errors
    ///
    /// When the charter names the node under another transport key.
    pub fn check_transport(
        &self,
        node: NodeId,
        transport: &ResistantKey,
    ) -> Result<(), CharterError> {
        let named = self.peers().get(&node).map(Peer::key);
        if named.is_none_or(|key| key == transport) {
            Ok(())
        } else {
            Err(CharterError::OtherKeys(node))
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::num::NonZeroU32;
    use std::time::Duration;

    use oleaph_bft::{ChunkHash, Setting, Terms, Writers};
    use oleaph_consensus::NodeId;
    use oleaph_crypto::ic::RootKey;
    use oleaph_crypto::{Callers, KeyPurpose, NodeSecret, Principal, Trust};
    use oleaph_meta::Chartered;
    use oleaph_shard::{ShardId, SpaceId};

    use super::{
        Charter, CharterError, Form, Keeps, KeysIn, Pace, Prices, Problem, Quota, Shared, Slack,
        Tenants, Till, Unfit,
    };

    fn secret(id: u8) -> NodeSecret {
        NodeSecret::from_seed([id; 32])
    }

    /// The member line of node `id`, run by `operator`.
    fn member(id: u8, operator: &str) -> String {
        let transport = secret(id).public_key(KeyPurpose::Transport);
        let vote = secret(id).public_key(KeyPurpose::Enrolment);
        format!("member {id} 127.0.0.1:700{id} {transport} {vote} {operator}")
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
        assert_eq!(charter.chartered(), None, "no space");
        assert_eq!(charter.first().committee().size(), 2, "members");
        let peer = &charter.peers()[&NodeId::new(2)];
        assert_eq!(peer.addr().port(), 7002, "addr");
        assert_eq!(peer.key(), &secret(2).transport_key(), "transport key");
        assert_eq!(
            charter.first().committee().key(NodeId::new(1)),
            Some(&secret(1).public_key(KeyPurpose::Enrolment)),
            "vote key"
        );
        let reached = |node, secret: &NodeSecret| {
            let transport = secret.transport_key();
            charter.check_transport(NodeId::new(node), &transport)
        };
        assert_eq!(reached(1, &secret(1)), Ok(()), "seated");
        assert_eq!(
            reached(1, &secret(2)),
            Err(CharterError::OtherKeys(NodeId::new(1))),
            "another's secret"
        );
        assert_eq!(
            reached(3, &secret(3)),
            Ok(()),
            "one to join a later committee"
        );
    }

    #[test]
    fn a_charter_says_whether_spaces_share_the_shard() {
        let [ann, bob] = [1, 2].map(|id| Principal::of(&secret(id).public_key(KeyPurpose::Caller)));
        let parse = |lines: &str| Charter::parse(&format!("shard 40\n{lines}\n{}", member(1, "a")));
        let keeps = |lines: &str| parse(lines).unwrap().keeps().clone();
        assert_eq!(keeps(""), Keeps::Data);
        let shared = Shared::new(ShardId::new(90));
        assert_eq!(keeps("shared 90"), Keeps::Shared(shared));
        let till = Till::new(ann, Prices::new(270, 54, 43));
        let paid = Keeps::Shared(shared.paid_at(till));
        let line = format!("prepaid {ann} 270 54 43");
        assert_eq!(keeps(&format!("shared 90\n{line}")), paid);
        assert_eq!(keeps(&format!("{line}\nshared 90")), paid, "either first");
        let erases = Keeps::Shared(shared.paid_at(till.erasing_after(90)));
        assert_eq!(keeps(&format!("shared 90\n{line} 90")), erases);
        for kept in ["", "registry", &format!("steward {ann}")] {
            let refused = parse(&format!("{kept}\n{line}"));
            assert_eq!(refused, Err(CharterError::Unshared), "{kept}");
        }
        let limited = shared.on(Quota::new(5, 60));
        assert_eq!(keeps("shared 90 5 60"), Keeps::Shared(limited));
        let held = shared.on(Quota::new(5, 60).holding(7 << 20));
        assert_eq!(keeps("shared 90 5 60 7MiB"), Keeps::Shared(held));
        let quota = Quota::new(5, 60).holding(7 << 20).holding_in_all(1 << 30);
        assert_eq!(
            keeps("shared 90 5 60 7MiB 1GiB"),
            Keeps::Shared(shared.on(quota))
        );
        assert_eq!(
            keeps(&format!("steward {ann}\nsteward {bob}")),
            Keeps::Directory(Tenants::new([ann, bob]))
        );
        let only = Writers::Only([bob].into());
        let guarded = Keeps::Directory(Tenants::new([ann]).opened_by(only));
        let [names, opener] = [format!("steward {ann}"), format!("opener {bob}")];
        assert_eq!(keeps(&format!("{names}\n{opener}")), guarded);
        assert_eq!(
            keeps(&format!("{opener}\n{names}")),
            guarded,
            "either first"
        );
        let tagged = Tenants::new([ann]).called(oleaph_meta::tenants::Naming::Tagged);
        assert_eq!(
            keeps(&format!("names tagged\n{names}")),
            Keeps::Directory(tagged)
        );
        for other in ["", "registry", "shared 90"] {
            let refused = parse(&format!("{other}\n{opener}"));
            assert_eq!(refused, Err(CharterError::OpenersOfNone), "{other}");
            let nameless = parse(&format!("{other}\nnames tagged"));
            assert_eq!(nameless, Err(CharterError::NamesOfNone), "{other}");
        }

        let twice = |problem| Err(CharterError::Line { line: 3, problem });
        for (lines, problem) in [
            ("registry\nshared 90".to_owned(), Problem::SecondKeeping),
            ("shared 90\nshared 91".to_owned(), Problem::SecondKeeping),
            (format!("shared 90\nsteward {ann}"), Problem::SecondKeeping),
            (format!("steward {ann}\nregistry"), Problem::SecondKeeping),
            (
                format!("steward {ann}\nsteward {ann}"),
                Problem::SameSteward(ann),
            ),
            (format!("{opener}\n{opener}"), Problem::SameOpener(bob)),
            ("\nopener bob".to_owned(), Problem::Unreadable),
            (
                "names tagged\nnames tagged".to_owned(),
                Problem::SecondNames,
            ),
            (format!("{line}\n{line}"), Problem::SecondTill),
            (
                format!("\nprepaid {ann} 270 54"),
                Problem::Unknown(Form::Charter),
            ),
            (format!("\nprepaid {ann} 270 x 43"), Problem::Unreadable),
            (format!("\nprepaid {ann} 270 54 43 x"), Problem::Unreadable),
            (
                format!("\nprepaid {ann} 270 54 43 90 90"),
                Problem::Unknown(Form::Charter),
            ),
            (format!("\nprepaid {ann} 270 54 -1"), Problem::Unreadable),
            ("\nprepaid ann 270 54 43".to_owned(), Problem::Unreadable),
            ("\nshared s90".to_owned(), Problem::Unreadable),
            ("\nshared 90 5".to_owned(), Problem::Unknown(Form::Charter)),
            ("\nshared 90 5 many".to_owned(), Problem::Unreadable),
            ("\nshared 90 5 60 7".to_owned(), Problem::Unreadable),
            (
                "\nshared 90 5 60 7MiB 8MiB 9MiB".to_owned(),
                Problem::Unknown(Form::Charter),
            ),
            ("\nshared 90 5 60 7MiB 8".to_owned(), Problem::Unreadable),
        ] {
            assert_eq!(parse(&lines), twice(problem), "{lines}");
        }
        for kept in ["shared 90".to_owned(), format!("steward {ann}")] {
            assert_eq!(
                parse(&format!("{kept}\nwriter {bob}")),
                Err(CharterError::WritersOfShared),
                "{kept}"
            );
        }
    }

    #[test]
    fn a_charter_may_make_a_space() {
        let text = format!(
            "shard 40\nspace 7 ledger\n{}\n{}",
            member(2, "bob"),
            member(1, "alice")
        );
        let chartered = Charter::parse(&text).unwrap().chartered();
        let members = [NodeId::new(1), NodeId::new(2)].into();
        let expected = Chartered::new(
            "ledger".parse().unwrap(),
            SpaceId::new(7),
            ShardId::new(40),
            members,
        );
        assert_eq!(chartered, Some(expected), "the space and its committee");
    }

    #[test]
    fn a_charter_may_keep_the_registry() {
        let data = format!("shard 90\n{}", member(1, "a"));
        assert_eq!(Charter::parse(&data).unwrap().keeps(), &Keeps::Data, "data");
        let registry = format!("{data}\nregistry");
        assert_eq!(
            Charter::parse(&registry).unwrap().keeps(),
            &Keeps::Registry,
            "the registry"
        );
        assert_eq!(
            Charter::parse(&format!("{registry}\nregistry")),
            Err(CharterError::Line {
                line: 4,
                problem: Problem::SecondKeeping,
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
    fn a_charter_may_have_the_keys_kept_in_files() {
        let data = format!("shard 1\n{}", member(1, "a"));
        assert_eq!(Charter::parse(&data).unwrap().keys_in(), KeysIn::Memory);
        let filed = format!("{data}\nkeys files");
        assert_eq!(
            Charter::parse(&filed).unwrap().keys_in(),
            KeysIn::Files(Slack::DEFAULT)
        );
        assert_eq!(
            Charter::parse(&format!("{filed}\nkeys files")),
            Err(CharterError::Line {
                line: 4,
                problem: Problem::SecondKeys,
            }),
            "once"
        );
    }

    //= docs/bft.md#levels
    //# A new shard starts on level 1.
    #[test]
    fn a_charter_may_start_its_shard_on_a_later_level() {
        let data = format!("shard 1\n{}", member(1, "a"));
        let level = |text: &str| {
            let charter = Charter::parse(text).unwrap();
            charter.terms().heading()
        };
        assert_eq!(level(&data).to_string(), "level 1", "without the line");
        let third = format!("{data}\nlevel 3");
        assert_eq!(level(&third).to_string(), "level 3");
        for (line, problem) in [
            ("level 3", Problem::SecondLevel),
            ("level 0", Problem::Unreadable),
            ("level raise", Problem::Unreadable),
        ] {
            assert_eq!(
                Charter::parse(&format!("{third}\n{line}")),
                Err(CharterError::Line { line: 4, problem }),
                "{line}"
            );
        }
    }

    #[test]
    fn a_charter_may_say_how_long_archives_keep_the_shard() {
        let days = |days| NonZeroU32::new(days).unwrap();
        let data = format!("shard 1\n{}", member(1, "a"));
        let any = Charter::parse(&data).unwrap();
        assert_eq!(any.check_archive(NonZeroU32::MAX), Ok(()), "as it likes");
        let week = format!("{data}\narchive 7");
        let charter = Charter::parse(&week).unwrap();
        assert_eq!(charter.check_archive(days(6)), Ok(()));
        assert_eq!(charter.check_archive(days(7)), Ok(()));
        assert_eq!(
            charter.check_archive(days(8)),
            Err(CharterError::KeptTooLong {
                most: days(7),
                kept: days(8),
            })
        );
        for (line, problem) in [
            ("archive 9", Problem::SecondArchive),
            ("archive 0", Problem::Unreadable),
            ("archive week", Problem::Unreadable),
        ] {
            assert_eq!(
                Charter::parse(&format!("{week}\n{line}")),
                Err(CharterError::Line { line: 4, problem }),
                "{line}"
            );
        }
    }

    #[test]
    fn a_charter_may_start_from_another_shard_s_state() {
        let hash = ChunkHash::of(b"state");
        let new = format!("shard 41\n{}", member(1, "a"));
        assert_eq!(Charter::parse(&new).unwrap().restored(), None);
        let again = format!("{new}\nrestored {hash}");
        assert_eq!(Charter::parse(&again).unwrap().restored(), Some(hash));
        let twice = format!("shard 41\nrestored {hash}\nrestored {hash}");
        assert_eq!(
            Charter::parse(&twice),
            Err(CharterError::Line {
                line: 3,
                problem: Problem::SecondState,
            })
        );
        assert_eq!(
            Charter::parse("restored 12"),
            Err(CharterError::Line {
                line: 1,
                problem: Problem::Unreadable,
            })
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
                "space 7".to_owned(),
                line(1, Problem::Unknown(Form::Charter)),
            ),
            ("space x ledger".to_owned(), line(1, Problem::Unreadable)),
            ("space 7 Ledger".to_owned(), line(1, Problem::Unreadable)),
            (
                "space 7 a\nspace 8 b".to_owned(),
                line(2, Problem::SecondSpace),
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
