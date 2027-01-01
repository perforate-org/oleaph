//! Spaces that share a shard, each to a client as if it had a shard of
//! its own.
//!
//! A directory, a shard the client was given the charter of, says which
//! shard holds a space, and under which number. The client gives each
//! that it finds there a space and a shard of ids no other has, which
//! it alone knows: whoever reads or writes through the client uses them as
//! any other. A call on such a shard goes to the shard that many share,
//! with the space's prefix put on the keys it names, and taken off those
//! of the reply ([`Home`]). The committee, its proofs and what the client
//! signs are the shared shard's.
//!
//! Such a space holds keys, which writes and scripts change on their
//! own, and apps, which whoever may not read its keys calls too. Its shard
//! takes no part in a transaction across shards and keeps no graph: a call for
//! one is refused here.
//!
//! The directory also tells where each shard stands, so its charter is all a
//! client needs: it believes the committee of a shard it knows none of by the
//! directory's word, and follows it on from there ([`Lodging::listed`]).
//!
//! A space moves from one shard to another. So whatever a client reads
//! of the newest state of the shard it knows it on shows, in the same state,
//! whether the space is there; when it is not, or the shard bars a
//! write, the client looks in the directory again ([`Lodging::call`]).
//!
//! The client that opens a space brings its shard the errand to hold it
//! ([`Lodging::open`]), so that it may be written to at once. The one that
//! moves a space brings each shard its errand, and what the one gave to
//! the other ([`Lodging::rehouse`]), so that it may not be written to for as
//! short as may be. A member of the directory does the same for the moves that
//! others ask for ([`Lodging::convey`]), and the nodes run any errand left.

mod furnishing;
mod patience;

use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::time::Duration;

use oleaph_bft::dag::Recollection;
use oleaph_bft::{
    Awaited, Bygone, Credits, Deposit, Entries, Errand, Grounds, Residence, Tenancy, Tenant,
};
use oleaph_consensus::{NodeId, Peer};
use oleaph_crypto::Principal;
use oleaph_meta::SpaceName;
use oleaph_meta::global::Standing;
use oleaph_meta::tenants::founding::Purpose;
use oleaph_meta::tenants::{Ask, Listed, Naming, Phase, Sought, Tenants, bygone, standings};
use oleaph_shard::{Shard, ShardId, ShardMap, SpaceId};
use oleaph_storage::{
    Abort, Barred, Deadline, KeyValue, Outcome, Prefix, Quota, Span, Version, Window,
};

use self::furnishing::{Giver, furnish};
use self::patience::Patience;
use crate::remote::{Call, MAX_WINDOWS, Parting, Reply, Told as LiveTold};
use crate::shards::Shards;
use crate::shards::pauses::pauses;

/// Where a space that shares a shard is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Home {
    tenant: Tenant,
    /// The shard that holds it, with others.
    shard: ShardId,
}

/// What the shard that is said to hold a space answered of it.
#[derive(Debug)]
enum Told {
    /// This, and that the space is there.
    Sure(Reply),
    /// This, of a state in which the shard gave the space to another,
    /// which may hold it by now, or not yet.
    Given(Reply),
    /// Nothing of worth: the space is not there, or not to be written to
    /// there.
    Astray(Reply),
}

impl Told {
    /// What `reply` is worth of a shard that keeps `record` of the
    /// space in the same state.
    fn on(record: Option<&[u8]>, reply: Reply) -> Self {
        match record.map(Residence::from_bytes) {
            Some(Ok(residence)) if residence.there().is_some() => Self::Sure(reply),
            Some(Ok(Residence::Given(..))) => Self::Given(reply),
            Some(Ok(_) | Err(_)) | None => Self::Astray(reply),
        }
    }
}

/// The spaces a client routes to that a shard holds, by the ids it knows them
/// by.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Occupants {
    /// The space whose shard it is.
    whole: Option<SpaceId>,
    /// Those that share it, by where in it each is.
    areas: BTreeMap<Prefix, SpaceId>,
}

impl Occupants {
    /// `space` alone, whose shard it is.
    #[must_use]
    pub const fn whole(space: SpaceId) -> Self {
        Self {
            whole: Some(space),
            areas: BTreeMap::new(),
        }
    }

    /// The same, and `space`, which has `area` of the shard, or all of it.
    #[must_use]
    pub fn and(mut self, area: Option<Prefix>, space: SpaceId) -> Self {
        match area {
            None => self.whole = Some(space),
            Some(area) => {
                let _other = self.areas.insert(area, space);
            }
        }
        self
    }

    /// The space that has `area` of the shard, or all of it.
    #[must_use]
    pub fn of(&self, area: Option<&Prefix>) -> Option<SpaceId> {
        area.map_or(self.whole, |area| self.areas.get(area).copied())
    }
}

/// Where each space that shares a shard is, by the shard this client
/// routes it by, which no one else knows.
#[derive(Debug, Default)]
pub(super) struct Homes {
    held: BTreeMap<ShardId, Home>,
    /// Those kept from this client, which calls their apps alone.
    kept: BTreeSet<ShardId>,
}

/// Whether a space lets a client read where it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Sight {
    /// It does, or the client has not asked.
    Open,
    /// It does not: it is another's.
    Kept,
}

impl Homes {
    /// Where the space is that this client routes by `own`; `None` when
    /// `own` is no shard of only this client's.
    pub(super) fn of(&self, own: ShardId) -> Option<Home> {
        self.held.get(&own).copied()
    }

    /// Whether the space lets this client read it that it routes by `own`.
    pub(super) fn sight(&self, own: ShardId) -> Sight {
        if self.kept.contains(&own) {
            Sight::Kept
        } else {
            Sight::Open
        }
    }

    /// Notes that the space this client routes by `own` is kept from it.
    pub(super) fn keep_from(&mut self, own: ShardId) {
        let _new = self.kept.insert(own);
    }

    /// The map this client routes the space that `home` holds by, next
    /// to `maps`: of a shard of its own that only this client knows. It is
    /// the map of `known`, the id its name was last known by, for as long as
    /// that is the same space's. One that moved is routed by another
    /// shard than before, so that what began on the one it left, at a
    /// version of that, goes on there.
    pub(super) fn house(
        &mut self,
        maps: &BTreeMap<SpaceId, ShardMap>,
        known: Option<SpaceId>,
        home: Home,
    ) -> Option<ShardMap> {
        let last = known.and_then(|id| maps.get(&id));
        let last = last.and_then(|map| Some((map, self.of(map.iter().next()?.id())?)));
        let housed = u32::try_from(self.held.len()).ok()?;
        let id = match last {
            Some((map, held)) if held == home => return Some(map.clone()),
            Some((map, held)) if held.holds_the_same_as(home) => map.space(),
            Some(_) | None => {
                let id = SpaceId::private(housed)?;
                (!maps.contains_key(&id)).then_some(id)?
            }
        };
        let own = ShardId::new(u64::MAX.checked_sub(housed.into())?);
        let map = ShardMap::from_shards(id, [Shard::whole(id, own)])?;
        let _new = self.held.insert(own, home);
        Some(map)
    }
}

/// What a client is told of a call that such a space does not take.
const KEYS_AND_APPS: &str = "a space that shares a shard holds keys and apps alone: it takes no \
                             part in a transaction across shards and keeps no graph";

/// What a client is told of a space whose shard was gone, and started again as
/// it was before the space came there.
const LOST: &str = "the space was lost with the shard that held it";

/// Why a shard does not do what one who may not ask it asks.
pub(super) const UNALLOWED: Abort = Abort::Barred(Barred::Unallowed);

impl Home {
    /// Where `tenant` is, on `shard`.
    const fn new(tenant: Tenant, shard: ShardId) -> Self {
        Self { tenant, shard }
    }

    /// Whether the space is the one that `other` holds, on the same
    /// shard or on another.
    fn holds_the_same_as(self, other: Self) -> bool {
        self.tenant == other.tenant
    }

    /// The shard that holds the space, and its number there.
    pub(super) const fn place(self) -> (ShardId, Tenant) {
        (self.shard, self.tenant)
    }

    /// The part of that shard that is the space's.
    pub(super) fn area(self) -> Prefix {
        self.tenant.prefix()
    }

    /// The shard that holds the space, with others.
    pub(super) const fn shard(self) -> ShardId {
        self.shard
    }

    /// `call`, as the shard that holds the space takes it; `None` when a
    /// space that shares a shard takes no such call.
    pub(super) fn ask(self, call: Call) -> Option<Call> {
        placed(&self.tenant.prefix(), call)
    }

    /// `reply`, which that shard gave, as the space's own shard would.
    pub(super) fn tell(self, reply: Reply) -> Reply {
        let prefix = self.tenant.prefix();
        told(&prefix, reply).unwrap_or_else(|| {
            Reply::Failed("the shard answered about keys not the space's".to_owned())
        })
    }

    /// What a member of that shard `told`, as one of the space's own would.
    pub(super) fn retell(self, told: LiveTold) -> Option<LiveTold> {
        told.known_in(&self.tenant.prefix())
    }

    /// What `call` comes to on `own`, by which the client alone routes the
    /// space, when `ask` asks the shard that is said to hold it.
    ///
    /// A read at a version needs no word of where the space is: whoever
    /// asks for one was told the version by a call that did. Nor does the
    /// version to call an app at, for one who may not read where the space is:
    /// the shard refuses the call when the space is not there.
    async fn call<F: Future<Output = Option<Reply>>>(
        self,
        (own, sight): (Shard, Sight),
        call: Call,
        ask: impl Fn(Call) -> F,
    ) -> Option<Told> {
        if let Call::Scan { at, window } = call {
            return self.scan((at, window), ask).await.map(Told::Sure);
        }
        if call == Call::Begin && sight == Sight::Kept {
            return ask(call)
                .await
                .map(|reply| Told::Sure(begun_on(own, reply)));
        }
        if call == Call::Begin {
            let begun = |at, _none| Reply::Begun { shard: own, at };
            return self.newest(&[], ask, begun).await;
        }
        if let Call::Latest(keys, _) = call {
            return self.newest(&keys, ask, Reply::Values).await;
        }
        let Some(asked) = self.ask(call) else {
            return Some(Told::Sure(Reply::Failed(KEYS_AND_APPS.to_owned())));
        };
        let reply = self.tell(ask(asked).await?);
        let is_barred = matches!(
            &reply,
            Reply::Applied(Outcome::Aborted(why)) | Reply::Refused(why) if *why == UNALLOWED
        );
        Some(if is_barred {
            Told::Astray(reply)
        } else {
            Told::Sure(reply)
        })
    }

    /// What `tells` makes of the newest values of `keys`, and of the version
    /// they are of, which `ask` asks the shard for with the record of the
    /// space: one proof shows them all.
    async fn newest<F: Future<Output = Option<Reply>>>(
        self,
        keys: &[Vec<u8>],
        ask: impl Fn(Call) -> F,
        tells: impl FnOnce(Version, Vec<Option<Vec<u8>>>) -> Reply,
    ) -> Option<Told> {
        // A shard answers a guest of its members each key once.
        let once: BTreeSet<&Vec<u8>> = keys.iter().collect();
        let owned = once.iter().map(|key| self.tenant.key(key));
        let asked = owned.chain([self.tenant.record()]).collect();
        let reply = ask(Call::Latest(asked, Quota::MOST)).await?;
        let Reply::Values(at, mut values) = reply else {
            // The shard shows a guest of its members nothing of a space
            // it does not hold, no more than of one that is not the guest's.
            return Some(if reply == Reply::Refused(UNALLOWED) {
                Told::Astray(reply)
            } else {
                Told::Sure(reply)
            });
        };
        let record = values.pop().flatten();
        let values: BTreeMap<_, _> = once.into_iter().zip(values).collect();
        let values = keys.iter().map(|key| values.get(key).cloned().flatten());
        Some(Told::on(record.as_deref(), tells(at, values.collect())))
    }

    /// The entries of `window` as of the version `at`. The shard counts the
    /// space's prefix in how long a key is, so where `window` ends at so
    /// many bytes it may stop too soon: it is then asked for what is left.
    async fn scan<F: Future<Output = Option<Reply>>>(
        self,
        (at, window): (Version, Window),
        ask: impl Fn(Call) -> F,
    ) -> Option<Reply> {
        let prefix = self.tenant.prefix();
        let mut found = Vec::new();
        let mut rest = Some(window);
        while let Some(asked) = rest.take() {
            let placed = Window::new(prefix.span(asked.span())?, asked.order(), asked.limit());
            let asking = Call::Scan {
                at,
                window: placed.clone(),
            };
            let reply = ask(asking).await?;
            let is_cut = matches!(&reply, Reply::Entries(raw) if placed.full(raw).is_some());
            let reply = self.tell(reply);
            let Reply::Entries(page) = reply else {
                return Some(reply);
            };
            let left = page
                .iter()
                .fold(asked.limit(), |left, (key, value)| left.after(key, value));
            if is_cut && !left.is_reached() {
                let span = page.last().and_then(|(last, _)| asked.past(last));
                rest = span.map(|span| Window::new(span, asked.order(), left));
            }
            found.extend(page);
        }
        Some(Reply::Entries(found))
    }
}

/// `reply` to [`Call::Begin`], as of the shard `own`.
fn begun_on(own: Shard, reply: Reply) -> Reply {
    if let Reply::Begun { at, .. } = reply {
        Reply::Begun { shard: own, at }
    } else {
        reply
    }
}

/// `call`, with `prefix` on the keys it names and of the apps of the space
/// there, or `None` when it is of more than those.
fn placed(prefix: &Prefix, call: Call) -> Option<Call> {
    Some(match call {
        Call::Get { at, key } => Call::Get {
            at,
            key: prefix.key(&key),
        },
        Call::Parcel { at, span } => Call::Parcel {
            at,
            span: prefix.span(&span)?,
        },
        Call::Locked(spans) => Call::Locked(
            spans
                .iter()
                .map(|span| prefix.span(span))
                .collect::<Option<_>>()?,
        ),
        Call::Propose(command) => Call::Propose(command.under(prefix)?),
        Call::Query(query) => Call::Query(Box::new(query.within(prefix)?)),
        Call::Live(live) => Call::Live(Box::new(live.under(prefix)?)),
        Call::Face(_)
        | Call::Editions(_)
        | Call::Parting(Parting::Lacking { .. })
        | Call::Rollout(_)
        | Call::Publish(_) => Call::Within(prefix.clone(), Box::new(call)),
        // Of a body, whoever's it is.
        Call::Parting(Parting::Held(_)) | Call::Readiness(_) => call,
        // The first reads the newest of a crash fault tolerant shard, and
        // `Home::call` places the others.
        Call::LatestRange(_)
        | Call::Begin
        | Call::Latest(..)
        | Call::Stored(_)
        | Call::Scan { .. }
        | Call::LatestRanking(_)
        | Call::LatestIndexing(_)
        | Call::LatestSlice(..)
        | Call::LatestGraph(_)
        | Call::AsOf(_)
        | Call::Moving(_)
        | Call::History(_)
        | Call::Fate(_)
        | Call::Await { .. }
        | Call::Submit(_)
        | Call::Status { .. }
        | Call::Watch { .. }
        | Call::Certified(_)
        | Call::Txn(..)
        | Call::Deliver(..)
        | Call::Grounded(..)
        | Call::Listed(..)
        | Call::Hearing(_)
        | Call::Mails(_)
        | Call::Successions(_)
        | Call::Reshaped
        | Call::Search(_)
        | Call::Words(_)
        | Call::Route(_)
        | Call::Procedures
        | Call::Within(..)
        | Call::Rehearse(_)
        | Call::Share(_)
        | Call::Hold(_)
        | Call::Digests(_)
        | Call::Accept { .. }
        | Call::Witness { .. }
        | Call::Run(_) => return None,
    })
}

/// `reply`, with `prefix` off the keys it names; `None` when it names a key
/// without the prefix, or answers nothing that [`placed`] asks.
fn told(prefix: &Prefix, reply: Reply) -> Option<Reply> {
    let entry = |(key, value): KeyValue| Some((prefix.strip(&key)?.to_vec(), value));
    Some(match reply {
        Reply::Entries(entries) => {
            Reply::Entries(entries.into_iter().map(entry).collect::<Option<_>>()?)
        }
        Reply::Locked(locks) => {
            let on = |(key, lock): (Vec<u8>, _)| Some((prefix.strip(&key)?.to_vec(), lock));
            Reply::Locked(locks.into_iter().map(on).collect::<Option<_>>()?)
        }
        Reply::Parcel(Some(parcel)) => Reply::Parcel(Some(parcel.known_in(prefix)?)),
        Reply::Applied(outcome) => Reply::Applied(outcome.known_in(prefix)?),
        Reply::Refused(abort) => Reply::Refused(abort.known_in(prefix)?),
        Reply::Told(told) => Reply::Told(Box::new(told.known_in(prefix)?)),
        same @ (Reply::Parcel(None)
        | Reply::Value(_)
        | Reply::NotLeader(_)
        | Reply::Discarded(_)
        | Reply::NoReplica
        | Reply::TooLarge
        | Reply::Failed(_)
        | Reply::Parted(_)
        | Reply::Face(..)
        | Reply::Editions(..)
        | Reply::Rollout(_)
        | Reply::Readiness(_)
        | Reply::Noted(_)
        | Reply::Status(_)) => same,
        Reply::Begun { .. }
        | Reply::Values(..)
        | Reply::Map { .. }
        | Reply::Ranked(_)
        | Reply::Indexed(_)
        | Reply::Slice(_)
        | Reply::Graph(_)
        | Reply::AsOf(_)
        | Reply::Unsettled(_)
        | Reply::Beside(..)
        | Reply::Fate(_)
        | Reply::Moved(_)
        | Reply::History(_)
        | Reply::Misrouted(_)
        | Reply::Statuses(_)
        | Reply::Found(..)
        | Reply::Worded(_)
        | Reply::Judged(_)
        | Reply::Routed(_)
        | Reply::Procedures(_)
        | Reply::Rehearsed(_)
        | Reply::Held(_)
        | Reply::Stopped(_)
        | Reply::Grasped(_)
        | Reply::Shares(_)
        | Reply::Proof(_)
        | Reply::Certified(_)
        | Reply::Uncertified
        | Reply::Listed(_)
        | Reply::Successions(_)
        | Reply::Reshaped(_)
        | Reply::Digests(_)
        | Reply::Appended { .. }
        | Reply::Witnessed(_)
        | Reply::Ran(_) => return None,
    })
}

/// Why a space is not opened, not moved, or not erased.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Unopened {
    /// The client was given no directory, or neither the charter of the shard
    /// the directory places the space on nor, by the directory, where that
    /// stands.
    #[error("no charter leads to where the space is")]
    Unanchored,
    /// The client signs nothing, so that the space would be no one's.
    #[error("only a client that signs opens, moves or erases a space")]
    Unsigned,
    /// The members of the directory, or of the shard, did not answer.
    #[error("too few members answered")]
    Unanswered,
    /// The name is another's.
    #[error("the name is taken")]
    Taken,
    /// The name leaves no room for the tag that the directory puts after it.
    #[error("the name is too long: the directory puts a tag after it")]
    Lengthy,
    /// No space goes by the name.
    #[error("no space goes by the name")]
    Unnamed,
    /// The directory did not do it.
    #[error("the directory refused")]
    Refused,
    /// The shard of the space takes no word of this client on what was
    /// paid: it is not whom its spaces pay.
    #[error("the shard's spaces do not pay this client")]
    Unentrusted,
    /// The directory lists the space, but its shard has not run the
    /// errands before it yet, or not taken it over: it will, without this
    /// client.
    #[error("the space is listed, and its shard is to hold it still")]
    Pending,
    /// The space was to come back as it was at a moment, until its owner had it
    /// stay as it is.
    #[error("its owner had it stay as it is meanwhile")]
    Stayed,
    /// No node brought yet what the space held at the moment as which it is to
    /// come back. It stays as it is until one does.
    #[error(
        "no node has brought yet what the space held then: only one that keeps a record of the \
         shard it was on does. It stays as it is until then"
    )]
    Unrecorded,
}

/// Why a client resolves a space's name to none.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Unresolved {
    /// Nothing the client asked names it.
    #[error("no space goes by the name")]
    Unnamed,
    /// Only a region meta tells of it, a Byzantine fault tolerant one:
    /// neither a charter nor the global meta shard vouches for its
    /// committee.
    #[error("no charter vouches for the space's committee")]
    Unanchored,
    /// The global meta shard's members, or the nodes of the region meta,
    /// did not answer.
    #[error("no registry that may name it answered")]
    Unanswered,
    /// Its shard keeps it from this client, a guest of the shard's members:
    /// it is another's, or not there yet.
    #[error("the space is kept from this client")]
    Kept,
}

impl From<Unresolved> for Unopened {
    fn from(unresolved: Unresolved) -> Self {
        match unresolved {
            Unresolved::Unanchored => Self::Unanchored,
            Unresolved::Unnamed => Self::Unnamed,
            Unresolved::Unanswered => Self::Unanswered,
            Unresolved::Kept => Self::Taken,
        }
    }
}

/// `listed`, if the directory knows where its space is: of one that was moving
/// from a shard that is gone, it still has to ask the shard it went to.
fn found(listed: Listed) -> Result<Listed, Unresolved> {
    match listed.phase() {
        Phase::Asking(_) => Err(Unresolved::Unanswered),
        Phase::Open | Phase::Moving(_) | Phase::Erasing(_) | Phase::Lost | _ => Ok(listed),
    }
}

/// The version `reply`, to a write, says it committed at.
const fn committed(reply: &Reply) -> Option<Version> {
    if let Reply::Applied(Outcome::Committed(at)) = reply {
        Some(*at)
    } else {
        None
    }
}

/// How many times a client looks whether a space came back as it was before it
/// gives up, [`RETURN_PAUSE`] apart: a node that plays the heights of a large shard
/// again may take minutes.
const RETURNS: u32 = 300;

/// How many times it looks whether a space that moved was erased where it was,
/// as far apart: the directory hears of it every ten seconds.
const SETTLES: u32 = 30;

/// How long a client waits before it looks again.
const RETURN_PAUSE: Duration = Duration::from_secs(1);

/// A space on its way to a shard as it was on another.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Returning {
    tenant: Tenant,
    to: ShardId,
    from: Bygone,
}

impl Returning {
    /// Which shard it was on, and when.
    #[must_use]
    pub const fn from(&self) -> &Bygone {
        &self.from
    }
}

/// What a shard is read at: the committee that keeps it, and a version.
pub(super) type At = (BTreeSet<NodeId>, Version);

/// What finding, opening, moving and erasing spaces that share shards asks of
/// the client.
pub trait Lodges: Shards {
    /// The directory it was given, if any.
    fn directory(&self) -> Option<ShardId>;

    /// How that calls the spaces it opens.
    fn naming(&self) -> Naming;

    /// Whom it signs as, if it signs.
    fn writer(&self) -> Option<Principal>;

    /// Whether it believes a committee of `shard`.
    fn believes(&self, shard: ShardId) -> bool;

    /// The nodes that keep `shard`, by a committee that it believes.
    fn kept_by(&self, shard: ShardId) -> Option<BTreeMap<NodeId, Peer>>;

    /// Believes from now on that `shard` stands as `standing` says, unless it
    /// followed it further already.
    fn believe(&self, shard: ShardId, standing: Standing);

    /// The committee that keeps `shard` now, and a version to read it at:
    /// `at`, or else one that the committee reached.
    fn begun(
        &self,
        shard: ShardId,
        at: Option<Version>,
    ) -> impl Future<Output = Result<At, Unresolved>> + Send;

    /// What `shard` held at `at` under `key`.
    ///
    /// # Errors
    ///
    /// When its members do not answer, or do not let this client see.
    fn value(
        &self,
        shard: ShardId,
        at: &At,
        key: Vec<u8>,
    ) -> impl Future<Output = Result<Option<Vec<u8>>, Unresolved>> + Send;

    /// What `shard` holds of `windows`, with what proves it to other shards, as
    /// the first of its members tells that proves what `shows` says is enough;
    /// `None` when none does.
    fn proven(
        &self,
        shard: ShardId,
        windows: Vec<Window>,
        shows: impl Fn(&Entries) -> bool + Send + Sync,
    ) -> impl Future<Output = Option<(Grounds, Entries)>> + Send;

    /// Has `shard`, which rules of its own govern, take the bytes of
    /// `command`, on `grounds` if any: the reply once it settled.
    fn submit(
        &self,
        shard: ShardId,
        command: Vec<u8>,
        grounds: Option<&Grounds>,
    ) -> impl Future<Output = Option<Reply>> + Send;

    /// Routes the space named `name` from now on to where `home` says:
    /// its id here.
    ///
    /// # Errors
    ///
    /// When it believes no committee of the shard there.
    fn house(&self, name: &SpaceName, home: Home) -> Result<SpaceId, Unresolved>;

    /// Notes that the space is another's, and kept from this client, that it
    /// routes by `own`.
    fn keep_from(&self, own: ShardId);
}

/// A client that finds, opens and erases spaces that share shards, in the
/// directory it was given.
#[derive(Debug)]
pub struct Lodging<'client, C> {
    client: &'client C,
}

impl<'client, C: Lodges> Lodging<'client, C> {
    /// What `client` finds and opens.
    pub(super) const fn new(client: &'client C) -> Self {
        Self { client }
    }

    /// The space named `name`, as the directory lists it at version
    /// `at`, or as it does now; `None` when it lists none by the name, or
    /// the client was given no directory.
    async fn looked_up(
        &self,
        name: &SpaceName,
        at: Option<Version>,
    ) -> Result<Option<(Tenant, Listed)>, Unresolved> {
        let Some(directory) = self.client.directory() else {
            return Ok(None);
        };
        match self.client.naming().sought(name) {
            Sought::Under(key) => self.under((directory, at), key).await,
            Sought::Is(tenant) => {
                let at = self.client.begun(directory, at).await?;
                let listed = self.listed((directory, &at), tenant).await?;
                let listed = listed.filter(|listed| listed.name() == name);
                Ok(listed.map(|listed| (tenant, listed)))
            }
            Sought::Nowhere | _ => Ok(None),
        }
    }

    /// The space whose number `directory` has under `key` at version `at`, or
    /// now, as it lists it then; `None` when it has none there.
    async fn under(
        &self,
        (directory, at): (ShardId, Option<Version>),
        key: Vec<u8>,
    ) -> Result<Option<(Tenant, Listed)>, Unresolved> {
        let at = self.client.begun(directory, at).await?;
        let Some(number) = self.client.value(directory, &at, key).await? else {
            return Ok(None);
        };
        let tenant = Tenants::number(&number).map_err(|_| Unresolved::Unanswered)?;
        let listed = self.listed((directory, &at), tenant).await?;
        Ok(Some((tenant, listed.ok_or(Unresolved::Unanswered)?)))
    }

    /// `tenant`, as `directory` lists it at `at`; `None` when it does not.
    /// The client knows whom to believe of the shards that hold it, or are
    /// to, from then on, if the directory tells.
    async fn listed(
        &self,
        (directory, at): (ShardId, &At),
        tenant: Tenant,
    ) -> Result<Option<Listed>, Unresolved> {
        let entry = Tenants::entry_key(tenant);
        let entry = self.client.value(directory, at, entry).await?;
        let listed = entry.map(|entry| Listed::from_bytes(&entry)).transpose();
        let listed = listed.map_err(|_| Unresolved::Unanswered)?;
        if let Some(listed) = &listed {
            self.led_to((directory, at), listed.shard()).await?;
            if let Some(to) = listed.goes_to() {
                self.led_to((directory, at), to).await?;
            }
        }
        Ok(listed)
    }

    /// Has the client believe that `shard` stands where `directory` says at
    /// `at`, if it knows no committee of it yet and the directory tells.
    async fn led_to(
        &self,
        (directory, at): (ShardId, &At),
        shard: ShardId,
    ) -> Result<(), Unresolved> {
        if self.client.believes(shard) {
            return Ok(());
        }
        let said = self.client.value(directory, at, standings::key(shard));
        if let Some(said) = said.await? {
            let standing = Standing::from_bytes(&said).map_err(|_| Unresolved::Unanswered)?;
            self.client.believe(shard, standing);
        }
        Ok(())
    }

    /// What `call` comes to on `own`, by which the client alone routes the
    /// space that `home` holds, when `ask` asks the shard there.
    ///
    /// A space that moved is routed anew, and `call`, which changed
    /// nothing, told to be misrouted: whoever made it finds the space
    /// where it is now. So is one the shard does not take yet, or no more,
    /// until the space is where the directory says. While it moves, no
    /// shard takes a write to it, and the one that gave it answers for it:
    /// nobody the directory tells where it is wrote to the other.
    ///
    /// A shard that does not answer may be gone, and another go on in place of
    /// it: the next call goes there, once the directory says that the space
    /// is there. Until then, none does.
    pub(super) async fn call<F: Future<Output = Option<Reply>>>(
        &self,
        (own, home, sight): (Shard, Home, Sight),
        call: Call,
        ask: impl Fn(Call) -> F + Clone,
    ) -> Option<Reply> {
        let begins = (call == Call::Begin).then_some(Call::Begin);
        let told = home.call((own.clone(), sight), call, ask.clone()).await;
        if let Some(Told::Sure(reply)) = told {
            return Some(reply);
        }
        let Some(listed) = self
            .looked_for(home)
            .await?
            .filter(|listed| !matches!(listed.phase(), Phase::Erasing(_)))
        else {
            return Some(Reply::Failed("the space was erased".to_owned()));
        };
        match listed.phase() {
            Phase::Lost => return Some(Reply::Failed(LOST.to_owned())),
            Phase::Asking(_) => return Some(Reply::Misrouted(own)),
            Phase::Open | Phase::Moving(_) | Phase::Erasing(_) | _ => {}
        }
        let there = Home::new(home.tenant, listed.shard());
        if there != home {
            let _id = self.client.house(listed.name(), there).ok()?;
            // One that did not say what became of it may have done it.
            return told.map(|_| Reply::Misrouted(own));
        }
        Some(match (told?, listed.phase()) {
            (Told::Given(reply), _) => reply,
            // It is there, and lets the sender not write.
            (Told::Astray(barred @ Reply::Applied(_)), Phase::Open) => barred,
            // Nor read. Its owner may, so the shard does not hold it yet.
            (Told::Astray(barred @ Reply::Refused(_)), Phase::Open)
                if self.client.writer() != Some(listed.owner()) =>
            {
                let Some(begin) = begins else {
                    return Some(barred);
                };
                // It may call the apps still.
                self.client.keep_from(own.id());
                begun_on(own, ask(begin).await?)
            }
            _ => Reply::Misrouted(own),
        })
    }

    /// What the directory says now of the space that `home` holds; `None` when
    /// that cannot be told.
    async fn looked_for(&self, home: Home) -> Option<Option<Listed>> {
        let directory = self.client.directory()?;
        let at = self.client.begun(directory, None).await.ok()?;
        self.listed((directory, &at), home.tenant).await.ok()
    }

    /// Routes the space that `home` holds anew if the directory says that it is
    /// on another shard: nothing changes when that cannot be told.
    pub(super) async fn follow(&self, home: Home) {
        let Some(Some(listed)) = self.looked_for(home).await else {
            return;
        };
        let there = Home::new(home.tenant, listed.shard());
        if there != home {
            let _routed = self.client.house(listed.name(), there);
        }
    }

    /// Routes the space named `name` from now on to the shard it shares,
    /// if the directory lists one that is not being erased: its id here.
    pub(super) async fn lodged(&self, name: &SpaceName) -> Result<Option<SpaceId>, Unresolved> {
        match self.looked_up(name, None).await? {
            Some((tenant, listed)) if !matches!(listed.phase(), Phase::Erasing(_)) => {
                let listed = found(listed)?;
                let home = Home::new(tenant, listed.shard());
                self.client.house(name, home).map(Some)
            }
            _ => Ok(None),
        }
    }

    /// Opens a space named `name` that shares a shard with others, as
    /// this client's signer's, and has its shard hold it: its id here, which
    /// may be read and written at once, and the name it goes by. One this signer
    /// opened before under the name is told as if it were new.
    ///
    /// # Errors
    ///
    /// [`Unopened`]; after [`Unopened::Pending`] or [`Unopened::Unanswered`]
    /// it may be open still, and asking again tells.
    pub async fn open(&self, name: &SpaceName) -> Result<(SpaceId, SpaceName), Unopened> {
        let (directory, owner) = self.owned()?;
        let ask = Ask::Open(name.clone());
        let (home, given) = self.opened(directory, (name, owner), &ask).await?;
        Ok((self.client.house(&given, home)?, given))
    }

    /// Opens a space named `name` that shares a shard with others for
    /// `owner`, whose it then is, and has its shard hold it: the name it goes by.
    /// One that `owner` has under the name is told as if it were new.
    ///
    /// # Errors
    ///
    /// As [`open`](Self::open).
    pub async fn open_for(
        &self,
        name: &SpaceName,
        owner: Principal,
    ) -> Result<SpaceName, Unopened> {
        let (directory, _) = self.owned()?;
        let ask = Ask::OpenFor(name.clone(), owner);
        let (_home, given) = self.opened(directory, (name, owner), &ask).await?;
        Ok(given)
    }

    /// Where the space is that `directory` opens for `owner` as it is `ask`ed,
    /// by `name`, once its shard holds it, and what it goes by.
    async fn opened(
        &self,
        directory: ShardId,
        (name, owner): (&SpaceName, Principal),
        ask: &Ask,
    ) -> Result<(Home, SpaceName), Unopened> {
        let naming = self.client.naming();
        if !naming.takes(name) {
            return Err(Unopened::Lengthy);
        }
        let at = self.ask_directory(directory, ask).await?;
        let key = naming.key(name, owner);
        let listed = self.under((directory, at), key).await?;
        let (tenant, listed) = listed.ok_or(Unopened::Refused)?;
        if listed.owner() != owner || matches!(listed.phase(), Phase::Erasing(_)) {
            return Err(Unopened::Taken);
        }
        let listed = found(listed)?;
        self.errands(directory, (listed.shard(), listed.opened()))
            .await?;
        let home = Home::new(tenant, listed.shard());
        Ok((home, listed.name().clone()))
    }

    /// Moves the space named `name` to the shard `to`, which others
    /// share, as this client's signer, a steward of the directory. It holds
    /// the space there once this returns.
    ///
    /// # Errors
    ///
    /// [`Unopened`]; asked again, it goes on where it stopped.
    pub async fn rehouse(&self, name: &SpaceName, to: ShardId) -> Result<(), Unopened> {
        let (directory, _) = self.owned()?;
        let listed = self.looked_up(name, None).await?;
        let (tenant, listed) = listed.ok_or(Unopened::Unnamed)?;
        let at = match listed.phase() {
            Phase::Open if listed.shard() == to => return Ok(()),
            // Asked before, by whomever.
            Phase::Moving(moving) if moving.to() == to => None,
            Phase::Asking(asking) if asking.moving().to() == to => None,
            Phase::Open | Phase::Moving(_) | Phase::Erasing(_) | _ => {
                let asked = Ask::Move(tenant, to);
                let asked = self.ask_directory(directory, &asked).await?;
                Some(asked.ok_or(Unopened::Refused)?)
            }
        };
        self.convey_at(directory, tenant, at).await
    }

    /// Has the shard `to` hold the space named `name` alone from now on,
    /// as this client's signer, a steward of the directory: a shard that
    /// holds no other. It holds the space, with all it held elsewhere,
    /// once this returns.
    ///
    /// # Errors
    ///
    /// [`Unopened`]; asked again, it goes on where it stopped.
    pub async fn reserve(&self, name: &SpaceName, to: ShardId) -> Result<(), Unopened> {
        let (directory, _) = self.owned()?;
        let listed = self.looked_up(name, None).await?;
        let (tenant, listed) = listed.ok_or(Unopened::Unnamed)?;
        if listed.on_its_way().is_some() {
            // The directory asks nothing more of one that is on its way.
            self.convey_at(directory, tenant, None).await?;
        }
        let asked = Ask::Reserve(tenant, to);
        let at = self.ask_directory(directory, &asked).await?;
        let at = at.ok_or(Unopened::Refused)?;
        self.convey_at(directory, tenant, Some(at)).await
    }

    /// Has the directory ask the committee of the shard `beside` to found the
    /// shard `new` on its nodes, for the space named `name` alone, as this
    /// client's signer, a steward of the directory. The space moves there
    /// once the nodes, whose operators have to let them, founded it, which this
    /// does not wait for.
    ///
    /// # Errors
    ///
    /// [`Unopened`].
    pub async fn found_for(
        &self,
        name: &SpaceName,
        (new, beside): (ShardId, ShardId),
    ) -> Result<(), Unopened> {
        let (directory, _) = self.owned()?;
        let listed = self.looked_up(name, None).await?;
        let (tenant, _) = listed.ok_or(Unopened::Unnamed)?;
        let asked = Ask::Found(beside, new, Purpose::Only(tenant));
        let at = self.ask_directory(directory, &asked).await?;
        at.map(drop).ok_or(Unopened::Refused)
    }

    /// Has the space named `name`, which is this client's signer's, come back as
    /// it was at the moment `at`. It is as it is now until
    /// [it is there](Self::returned). One that just moved has to be erased
    /// where it was first, which this waits for.
    ///
    /// # Errors
    ///
    /// [`Unopened`].
    pub async fn recall(&self, name: &SpaceName, at: Deadline) -> Result<(), Unopened> {
        for _look in 0..SETTLES {
            let listed = self.looked_up(name, None).await?;
            let (tenant, listed) = listed.ok_or(Unopened::Unnamed)?;
            let is_recalled = matches!(listed.phase(), Phase::Recalling(_));
            if is_recalled || listed.awaits(tenant).is_none() {
                break;
            }
            self.client.pause(RETURN_PAUSE).await;
        }
        self.asked_of(name, |tenant| Ask::Recall(tenant, at)).await
    }

    /// Has the space named `name`, which is this client's signer's, stay as it is,
    /// though it was to come back as it once was.
    ///
    /// # Errors
    ///
    /// [`Unopened`].
    pub async fn keep(&self, name: &SpaceName) -> Result<(), Unopened> {
        self.asked_of(name, Ask::Keep).await
    }

    /// Asks the directory what `ask` says of the space named `name`.
    async fn asked_of(
        &self,
        name: &SpaceName,
        ask: impl Fn(Tenant) -> Ask + Send,
    ) -> Result<(), Unopened> {
        let (directory, _) = self.owned()?;
        let listed = self.looked_up(name, None).await?;
        let (tenant, _) = listed.ok_or(Unopened::Unnamed)?;
        let asked = self.ask_directory(directory, &ask(tenant)).await?;
        asked.map(drop).ok_or(Unopened::Refused)
    }

    /// Waits until nodes brought all that the space named `name` held at the
    /// moment as which it is to [come back](Self::recall), if it is to: it moves
    /// then, and is there once it [came](Self::came).
    ///
    /// # Errors
    ///
    /// [`Unopened::Unrecorded`] when they did not for a while, as they may later;
    /// [`Unopened::Stayed`] when it is not to any more; or another [`Unopened`].
    pub async fn returned(&self, name: &SpaceName) -> Result<(), Unopened> {
        let mut from = None;
        for _look in 0..RETURNS {
            let listed = self.looked_up(name, None).await?;
            let (_, listed) = listed.ok_or(Unopened::Unnamed)?;
            match listed.phase() {
                Phase::Recalling(_) => from = Some(listed.shard()),
                // It went nowhere.
                Phase::Open if from == Some(listed.shard()) => return Err(Unopened::Stayed),
                Phase::Open
                | Phase::Moving(_)
                | Phase::Erasing(_)
                | Phase::Asking(_)
                | Phase::Lost
                | _ => return Ok(()),
            }
            self.client.pause(RETURN_PAUSE).await;
        }
        Err(Unopened::Unrecorded)
    }

    /// Brings the space named `name` to where it goes, if it goes anywhere: it is
    /// there once this returns.
    ///
    /// # Errors
    ///
    /// As [`convey`](Self::convey).
    pub async fn came(&self, name: &SpaceName) -> Result<(), Unopened> {
        let directory = self.client.directory().ok_or(Unopened::Unanchored)?;
        let listed = self.looked_up(name, None).await?;
        let (tenant, _) = listed.ok_or(Unopened::Unnamed)?;
        self.convey(directory, tenant).await
    }

    /// The spaces of `directory` that come back as they were on one of the shards
    /// `pasts`, `most` of each, and of which something is to come yet.
    ///
    /// # Errors
    ///
    /// [`Unopened`].
    pub async fn returning(
        &self,
        directory: ShardId,
        (pasts, most): (&BTreeSet<ShardId>, u64),
    ) -> Result<Vec<Returning>, Unopened> {
        let windows = pasts.iter().filter_map(|past| bygone::from(*past, most));
        let windows: Vec<_> = windows.collect();
        let mut listed = Entries::new();
        for some in windows.chunks(MAX_WINDOWS) {
            let some = self.client.proven(directory, some.to_vec(), |_| true);
            listed.extend(some.await.ok_or(Unopened::Unanswered)?.1);
        }
        let mut returning = Vec::new();
        for tenant in listed.iter().filter_map(|(key, _)| bygone::listed(key)) {
            let now = self.now((directory, None), tenant).await?;
            let Phase::Recalling(recalling) = now.phase() else {
                continue;
            };
            let (to, place) = recalling.asked();
            self.errands(directory, (to, place)).await?;
            let Some(Residence::Awaited(awaited)) = self.resides(to, tenant, None).await? else {
                continue;
            };
            if let Some((from, ..)) = awaited.recalled(tenant) {
                returning.push(Returning {
                    tenant,
                    to,
                    from: from.clone(),
                });
            }
        }
        Ok(returning)
    }

    /// Brings `returning`, a space of `directory`, all that it held in `past`, the
    /// shard it was on, as it was then, and has the space go on from there.
    ///
    /// # Errors
    ///
    /// [`Unopened::Refused`] when `past` is not the shard as it was then. Or another
    /// [`Unopened`]; asked again, it goes on where it stopped.
    pub async fn bring_back(
        &self,
        directory: ShardId,
        returning: &Returning,
        past: &Recollection,
    ) -> Result<(), Unopened> {
        let (tenant, to) = (returning.tenant, returning.to);
        let mut patience = Patience::new();
        let mut at = None;
        let mut apps = Some(past);
        while let Some(Residence::Awaited(awaited)) = self.resides(to, tenant, at).await? {
            patience.sees(&awaited);
            let Some((_, state, window)) = awaited.recalled(tenant) else {
                break;
            };
            // It takes them once it knows of which state they are.
            if state.is_some()
                && let Some(giver) = apps.take()
            {
                furnish(self.client, (tenant, to), giver).await;
            }
            let (command, shown) = match state {
                None => {
                    let (testimony, shown) = past.begin(tenant).map_err(|_| Unopened::Refused)?;
                    let testimony = testimony.to_bytes().map_err(|_| Unopened::Refused)?;
                    (testimony, shown)
                }
                Some(state) if state == past.root() => {
                    let shown = past.show(&window).map_err(|_| Unopened::Refused)?;
                    (tenant.landing(), shown)
                }
                Some(_) => return Err(Unopened::Refused),
            };
            at = self.show(to, command, shown).await;
            let pause = patience.next(at.as_ref()).ok_or(Unopened::Pending)?;
            self.client.pause(pause.length()).await;
        }
        let now = self.now((directory, None), tenant).await?;
        self.learnt(directory, (tenant, &now)).await?;
        self.convey(directory, tenant).await
    }

    /// Brings `tenant`, which `directory` is moving, to where it goes, with
    /// all it holds, whoever asked for the move. The shard there holds it once
    /// this returns; one that moves nowhere stays.
    ///
    /// # Errors
    ///
    /// [`Unopened`]; asked again, it goes on where it stopped.
    pub async fn convey(&self, directory: ShardId, tenant: Tenant) -> Result<(), Unopened> {
        self.convey_at(directory, tenant, None).await
    }

    /// As [`convey`](Self::convey), of a move that `directory` tells of at version
    /// `at` or now. One whose shard was gone may have come there before: that
    /// shard says so first.
    async fn convey_at(
        &self,
        directory: ShardId,
        tenant: Tenant,
        at: Option<Version>,
    ) -> Result<(), Unopened> {
        let mut now = self.now((directory, at), tenant).await?;
        if let Phase::Asking(asking) = now.phase() {
            let moving = asking.moving();
            let expect = (moving.to(), moving.expected());
            self.errands(directory, expect).await?;
            self.learnt(directory, (tenant, &now)).await?;
            now = self.now((directory, None), tenant).await?;
        }
        // Another may have brought it by now.
        let Phase::Moving(moving) = now.phase() else {
            return Ok(());
        };
        let (giver, to) = (now.shard(), moving.to());
        self.errands(directory, (to, moving.expected())).await?;
        self.errands(directory, (giver, moving.given())).await?;
        self.landed(tenant, [giver, to]).await?;
        self.learnt(directory, (tenant, &now)).await
    }

    /// `tenant`, as `directory` lists it at `at`, or now.
    async fn now(
        &self,
        (directory, at): (ShardId, Option<Version>),
        tenant: Tenant,
    ) -> Result<Listed, Unopened> {
        let at = self.client.begun(directory, at).await?;
        let listed = self.listed((directory, &at), tenant).await?;
        listed.ok_or(Unopened::Unanswered)
    }

    /// Has `directory` lead `tenant` on to the shard `heir`, which goes on in
    /// place of one it was on, was going to or left a copy on, by what
    /// `heir` proves to have of it.
    ///
    /// # Errors
    ///
    /// [`Unopened`]; asked again, it goes on where it stopped.
    pub async fn lead_on(
        &self,
        directory: ShardId,
        (tenant, heir): (Tenant, ShardId),
    ) -> Result<(), Unopened> {
        let at = self.client.begun(directory, None).await?;
        self.led_to((directory, &at), heir).await?;
        let record = Window::from(Span::only(&tenant.record()));
        let shown = self.client.proven(heir, vec![record], |_| true).await;
        let shown = shown.map(|(grounds, _)| grounds);
        let shown = shown.ok_or(Unopened::Unanswered)?;
        let adopt = Ask::Adopt(tenant).to_bytes();
        let adopt = adopt.map_err(|_| Unopened::Refused)?;
        let led = self.show(directory, adopt, Some(shown)).await;
        led.map(drop).ok_or(Unopened::Refused)
    }

    /// Has `heir`, which goes on in place of another, erase what it has of
    /// `strays`, one after another: spaces that `directory` knows to have nothing
    /// there.
    ///
    /// # Errors
    ///
    /// [`Unopened`]; asked again, it goes on where it stopped.
    pub async fn clear(
        &self,
        directory: ShardId,
        (heir, strays): (ShardId, &[Tenant]),
    ) -> Result<(), Unopened> {
        let at = self.client.begun(directory, None).await?;
        self.led_to((directory, &at), heir).await?;
        let record = |tenant: &Tenant| Window::from(Span::only(&tenant.record()));
        let records = strays.iter().map(record).collect();
        let shown = self.client.proven(heir, records, |_| true).await;
        let (_, held) = shown.ok_or(Unopened::Unanswered)?;
        let has = |tenant: &&Tenant| held.iter().any(|(key, _)| *key == tenant.record());
        for stray in strays.iter().filter(has) {
            self.clear_one(directory, (heir, *stray)).await?;
        }
        Ok(())
    }

    /// Has `heir` erase what it has of `stray`.
    async fn clear_one(
        &self,
        directory: ShardId,
        (heir, stray): (ShardId, Tenant),
    ) -> Result<(), Unopened> {
        // The directory takes what a shard has only once that ran all it was
        // asked.
        let keys = [Errand::COUNT.to_vec(), stray.record()];
        let windows = keys.map(|key| Window::from(Span::only(&key)));
        let shown = self.client.proven(heir, windows.to_vec(), |_| true).await;
        let (grounds, entries) = shown.ok_or(Unopened::Unanswered)?;
        let count = entries.iter().find(|(key, _)| key == Errand::COUNT);
        let ran = Errand::ran_by(count.map(|(_, count)| count.as_slice()));
        let clear = Ask::Clear(heir, stray).to_bytes();
        let clear = clear.map_err(|_| Unopened::Refused)?;
        let asked = self.show(directory, clear, Some(grounds)).await;
        let place = asked.and(ran).ok_or(Unopened::Refused)?;
        self.errands(directory, (heir, place)).await
    }

    /// Erases the space named `name`, which this client's signer opened,
    /// and all it holds, for good. Its shard does so a little later, and the
    /// name is free again after.
    ///
    /// # Errors
    ///
    /// [`Unopened`].
    pub async fn erase(&self, name: &SpaceName) -> Result<(), Unopened> {
        let (directory, owner) = self.owned()?;
        let listed = self.looked_up(name, None).await?;
        let (tenant, listed) = listed.ok_or(Unopened::Unnamed)?;
        if listed.owner() != owner {
            return Err(Unopened::Taken);
        }
        if !matches!(listed.phase(), Phase::Erasing(_)) {
            let erased = self.ask_directory(directory, &Ask::Erase(tenant)).await?;
            let _at = erased.ok_or(Unopened::Refused)?;
        }
        Ok(())
    }

    /// Tells the shard of the space named `name`, whose spaces pay
    /// this client's signer, that `paid` was paid for it in all since it was
    /// opened. Telling it the same again changes nothing.
    ///
    /// # Errors
    ///
    /// [`Unopened`]; asked again, it goes on where it stopped.
    pub async fn pay(&self, name: &SpaceName, paid: Credits) -> Result<(), Unopened> {
        let _signs = self.client.writer().ok_or(Unopened::Unsigned)?;
        for pause in pauses() {
            let (tenant, listed) = self.placed(name).await?;
            let shard = listed.shard();
            let deposit = Deposit::new(tenant, paid).to_bytes();
            let reply = self.client.submit(shard, deposit, None).await;
            if reply.as_ref().and_then(committed).is_some() {
                return Ok(());
            }
            // Told before, or the space is on its way to another shard.
            let residence = match self.resides(shard, tenant, None).await {
                Err(Unopened::Taken) => return Err(Unopened::Unentrusted),
                residence => residence?,
            };
            match residence.as_ref().and_then(Residence::there) {
                Some(tenancy) if tenancy.account().paid() >= paid => return Ok(()),
                Some(_) if reply.is_some() => return Err(Unopened::Unentrusted),
                _ => self.client.pause(pause).await,
            }
        }
        Err(Unopened::Pending)
    }

    /// What the shard of the space named `name`, which others share,
    /// keeps of it: what it used, what it holds and what was paid for it. And
    /// which shard that is.
    ///
    /// # Errors
    ///
    /// [`Unopened`].
    pub async fn tenancy(&self, name: &SpaceName) -> Result<(ShardId, Tenancy), Unopened> {
        for pause in pauses() {
            let (tenant, listed) = self.placed(name).await?;
            let shard = listed.shard();
            match self.resides(shard, tenant, None).await {
                Ok(Some(
                    Residence::Here { tenancy, .. }
                    | Residence::Leaving(_, tenancy)
                    | Residence::Given(_, tenancy),
                )) => {
                    return Ok((shard, tenancy));
                }
                // Its own may be on its way there still.
                Err(why)
                    if why != Unopened::Taken || self.client.writer() != Some(listed.owner()) =>
                {
                    return Err(why);
                }
                _ => self.client.pause(pause).await,
            }
        }
        Err(Unopened::Pending)
    }

    /// The shards that the space named `name`, which shares one, left within a
    /// week before `second`, and who keeps each, of those that the directory
    /// still tells where they stand. None, unless whoever asks may read the
    /// space. From now on this client routes the space to where it is.
    ///
    /// # Errors
    ///
    /// [`Unopened`].
    pub async fn left(
        &self,
        name: &SpaceName,
        second: u64,
    ) -> Result<BTreeMap<ShardId, BTreeMap<NodeId, Peer>>, Unopened> {
        let directory = self.client.directory().ok_or(Unopened::Unanchored)?;
        let (tenant, listed) = self.placed(name).await?;
        let record = self.resides(listed.shard(), tenant, None).await?;
        let home = Home::new(tenant, listed.shard());
        let _routed = self.client.house(listed.name(), home);
        let tenancy = record.as_ref().and_then(Residence::whose);
        let trace = tenancy.map(|tenancy| tenancy.trace().lately(second));
        let at = self.client.begun(directory, None).await?;
        let mut left = BTreeMap::new();
        for shard in trace.into_iter().flatten() {
            self.led_to((directory, &at), shard).await?;
            left.extend(self.client.kept_by(shard).map(|peers| (shard, peers)));
        }
        Ok(left)
    }

    /// The number of the space named `name`, and what the directory says
    /// of it.
    async fn placed(&self, name: &SpaceName) -> Result<(Tenant, Listed), Unopened> {
        let _directory = self.client.directory().ok_or(Unopened::Unanchored)?;
        let listed = self.looked_up(name, None).await?;
        let (tenant, listed) = listed.ok_or(Unopened::Unnamed)?;
        Ok((tenant, found(listed)?))
    }

    /// The directory, and whose what this client opens there is.
    fn owned(&self) -> Result<(ShardId, Principal), Unopened> {
        let directory = self.client.directory().ok_or(Unopened::Unanchored)?;
        let owner = self.client.writer().ok_or(Unopened::Unsigned)?;
        Ok((directory, owner))
    }

    /// Asks `ask` of the directory: the version it did it at, or `None` when
    /// it did not.
    async fn ask_directory(
        &self,
        directory: ShardId,
        ask: &Ask,
    ) -> Result<Option<Version>, Unopened> {
        let bytes = ask.to_bytes().map_err(|_| Unopened::Refused)?;
        let reply = self.client.submit(directory, bytes, None).await;
        Ok(committed(&reply.ok_or(Unopened::Unanswered)?))
    }

    /// Brings `shard` its errands, until it ran the one at `place`. Others
    /// may bring the same meanwhile: one that is brought twice runs once.
    async fn errands(
        &self,
        directory: ShardId,
        (shard, place): (ShardId, u64),
    ) -> Result<(), Unopened> {
        let mut patience = Patience::new();
        let mut at = None;
        loop {
            let ran = self.ran(shard, at).await?;
            if ran.is_some_and(|ran| ran > place) {
                return Ok(());
            }
            at = match ran {
                Some(ran) => {
                    patience.sees(&ran);
                    self.bring(directory, (shard, ran)).await
                }
                None => None,
            };
            let pause = patience.next(at.as_ref()).ok_or(Unopened::Pending)?;
            self.client.pause(pause.length()).await;
        }
    }

    /// Brings `taker` what `giver` holds of `tenant`, a chunk at a time, until
    /// it holds the space. Once it has nearly all, it has `giver` let the
    /// space go: nobody writes to it from then until the last chunk came.
    async fn landed(&self, tenant: Tenant, [giver, taker]: [ShardId; 2]) -> Result<(), Unopened> {
        let mut patience = Patience::new();
        let mut at = None;
        let mut gave = false;
        loop {
            let before = at;
            at = match self.resides(taker, tenant, at).await {
                Ok(Some(Residence::Here { .. })) => return Ok(()),
                Ok(Some(Residence::Awaited(awaited))) => {
                    patience.sees(&awaited);
                    gave = gave || self.let_go(tenant, [giver, taker], &awaited).await?;
                    self.next_chunk(tenant, [giver, taker], (&awaited, before))
                        .await?
                }
                // Kept from its owner too, a guest, until some of it came.
                Err(why) if why != Unopened::Taken => return Err(why),
                _ => None,
            };
            let pause = patience.next(at.as_ref()).ok_or(Unopened::Pending)?;
            self.client.pause(pause.length()).await;
        }
    }

    /// Brings `taker` the next chunk of `tenant` that it awaits, and the parts
    /// of the space's apps first where the one before did not land.
    async fn next_chunk(
        &self,
        tenant: Tenant,
        [giver, taker]: [ShardId; 2],
        (awaited, before): (&Awaited, Option<Version>),
    ) -> Result<Option<Version>, Unopened> {
        if before.is_none() {
            // Its owner may install another app while it moves.
            let client = self.client;
            let giver = Giver::new(client, giver);
            furnish(client, (tenant, taker), &giver).await;
        }
        let chunk = awaited.chunk(tenant).ok_or(Unopened::Refused)?;
        let held = self.proof(giver, chunk).await;
        Ok(self.show(taker, tenant.landing(), held).await)
    }

    /// Has `giver` let `tenant` go, if `taker` has nearly all of it, as
    /// `awaited` says: whether it did.
    async fn let_go(
        &self,
        tenant: Tenant,
        [giver, taker]: [ShardId; 2],
        awaited: &Awaited,
    ) -> Result<bool, Unopened> {
        if !awaited.is_copied(tenant) {
            return Ok(false);
        }
        let Some(Residence::Leaving(leaving, _)) = self.resides(giver, tenant, None).await? else {
            return Ok(false);
        };
        if !awaited.is_near(tenant, &leaving) {
            return Ok(false);
        }
        let record = Window::from(Span::only(&tenant.record()));
        let came = self.proof(taker, record).await;
        let went = self.show(giver, tenant.landing(), came).await;
        Ok(went.is_some())
    }

    /// Where `tenant` is, as `shard` says at version `at` or now; `None` when
    /// it has no record of it, or its members do not tell. It is taken when
    /// they keep it from this client.
    async fn resides(
        &self,
        shard: ShardId,
        tenant: Tenant,
        at: Option<Version>,
    ) -> Result<Option<Residence>, Unopened> {
        let at = match self.client.begun(shard, at).await {
            Err(Unresolved::Unanswered) => return Ok(None),
            begun => begun?,
        };
        let record = match self.client.value(shard, &at, tenant.record()).await {
            Err(Unresolved::Unanswered) => return Ok(None),
            record => record?,
        };
        Ok(record.and_then(|record| Residence::from_bytes(&record).ok()))
    }

    /// Has `directory` learn what it waits for of `tenant`, which it lists as
    /// `listed`.
    async fn learnt(
        &self,
        directory: ShardId,
        (tenant, listed): (Tenant, &Listed),
    ) -> Result<(), Unopened> {
        let Some((shard, key)) = listed.awaits(tenant) else {
            return Ok(());
        };
        let awaited = Window::from(Span::only(&key));
        let learn = Ask::Learn(tenant);
        let learn = learn.to_bytes().map_err(|_| Unopened::Refused)?;
        for pause in pauses() {
            let shown = self.proof(shard, awaited.clone()).await;
            if self.show(directory, learn.clone(), shown).await.is_some() {
                return Ok(());
            }
            // Another may have told it.
            let at = self.client.begun(directory, None).await?;
            let now = self.listed((directory, &at), tenant).await?;
            if now.is_none_or(|now| now.phase() != listed.phase()) {
                return Ok(());
            }
            self.client.pause(pause).await;
        }
        Err(Unopened::Pending)
    }

    /// What proves to other shards what `shard` holds of `window`, or `None`
    /// when it holds nothing there, or no member of it proves it.
    async fn proof(&self, shard: ShardId, window: Window) -> Option<Grounds> {
        let is_there = |entries: &Entries| !entries.is_empty();
        let proven = self.client.proven(shard, vec![window], is_there);
        proven.await.map(|(grounds, _)| grounds)
    }

    /// Has `shard` take `command` on what is `shown`, if anything is: the
    /// version it did at, or `None` when it did not.
    async fn show(
        &self,
        shard: ShardId,
        command: Vec<u8>,
        shown: Option<Grounds>,
    ) -> Option<Version> {
        let shown = shown?;
        let reply = self.client.submit(shard, command, Some(&shown));
        committed(&reply.await?)
    }

    /// How many errands `shard` ran, at version `at` or now; `None` when its
    /// members do not tell.
    async fn ran(&self, shard: ShardId, at: Option<Version>) -> Result<Option<u64>, Unopened> {
        let at = match self.client.begun(shard, at).await {
            Err(Unresolved::Unanswered) => return Ok(None),
            begun => begun?,
        };
        let count = self.client.value(shard, &at, Errand::COUNT.to_vec());
        let count = count.await.ok();
        Ok(count.and_then(|count| Errand::ran_by(count.as_deref())))
    }

    /// Has `shard` run a step of the errand at `place` that `directory` asks
    /// of it: the version it did at, or `None` when it did not.
    async fn bring(&self, directory: ShardId, (shard, place): (ShardId, u64)) -> Option<Version> {
        let asked = Window::from(Span::only(&Errand::key(shard, place)));
        let asked = self.proof(directory, asked).await;
        self.show(shard, Vec::new(), asked).await
    }
}

#[cfg(test)]
mod tests;
