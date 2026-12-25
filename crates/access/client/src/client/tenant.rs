//! Namespaces that share a shard, each to a client as if it had a shard of
//! its own.
//!
//! A directory, a shard the client was given the charter of, says which
//! shard holds a namespace, and under which number. The client gives each
//! that it finds there a namespace and a shard of ids no other has, which
//! it alone knows: whoever reads or writes through the client uses them as
//! any other. A call on such a shard goes to the shard that many share,
//! with the namespace's prefix put on the keys it names, and taken off those
//! of the reply ([`Home`]). The committee, its proofs and what the client
//! signs are the shared shard's.
//!
//! Such a namespace holds keys, which writes and scripts change on their
//! own. Its shard takes no part in a transaction across shards, runs no app
//! and keeps no graph: a call for one is refused here.
//!
//! The client that opens a namespace brings its shard the errand to hold it
//! ([`Lodging::open`]), so that it may be written to at once.

use std::collections::BTreeSet;
use std::future::Future;

use oleaph_bft::{Errand, Grounds, Tenant};
use oleaph_consensus::NodeId;
use oleaph_crypto::Principal;
use oleaph_meta::NamespaceName;
use oleaph_meta::tenants::{Ask, Listed, Phase, Tenants};
use oleaph_shard::{NamespaceId, Shard, ShardId};
use oleaph_storage::{End, KeyValue, Outcome, Prefix, Span, Version, Window};

use crate::remote::{Call, Reply};
use crate::shards::Shards;
use crate::shards::pauses::{Pauses, pauses};

/// The most steps of errands a client brings a shard before the one that
/// opens its own namespace: those of others may come first.
const MOST_STEPS: usize = 256;

/// Where a namespace that shares a shard is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Home {
    tenant: Tenant,
    /// The shard that holds it, with others.
    shard: ShardId,
}

/// What a client is told of a call that such a namespace does not take.
const KEYS_ALONE: &str = "a namespace that shares a shard holds keys alone: it takes no part in \
                          a transaction across shards, runs no app and keeps no graph";

impl Home {
    /// Where `tenant` is, on `shard`.
    const fn new(tenant: Tenant, shard: ShardId) -> Self {
        Self { tenant, shard }
    }

    /// Whether the namespace is the one that `other` holds.
    pub(super) fn holds_the_same_as(self, other: Self) -> bool {
        self.tenant == other.tenant
    }

    /// The shard that holds the namespace, with others.
    pub(super) const fn shard(self) -> ShardId {
        self.shard
    }

    /// `call`, as the shard that holds the namespace takes it; `None` when a
    /// namespace that shares a shard takes no such call.
    fn ask(self, call: Call) -> Option<Call> {
        placed(&self.tenant.prefix(), call)
    }

    /// `reply`, which that shard gave, as the namespace's own shard, `own`,
    /// would.
    fn tell(self, reply: Reply, own: Shard) -> Reply {
        let prefix = self.tenant.prefix();
        told(&prefix, reply, own).unwrap_or_else(|| {
            Reply::Failed("the shard answered about keys not the namespace's".to_owned())
        })
    }

    /// What `call` comes to on `own`, by which the client alone routes the
    /// namespace, when `ask` asks the shard that holds it.
    pub(super) async fn call<F: Future<Output = Option<Reply>>>(
        self,
        own: Shard,
        call: Call,
        ask: impl Fn(Call) -> F,
    ) -> Option<Reply> {
        if let Call::Scan { at, window } = call {
            return self.scan(own, (at, window), ask).await;
        }
        let Some(asked) = self.ask(call) else {
            return Some(Reply::Failed(KEYS_ALONE.to_owned()));
        };
        Some(self.tell(ask(asked).await?, own))
    }

    /// The entries of `window` as of the version `at`. The shard counts the
    /// namespace's prefix in how long a key is, so where `window` ends at so
    /// many bytes it may stop too soon: it is then asked for what is left.
    async fn scan<F: Future<Output = Option<Reply>>>(
        self,
        own: Shard,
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
            let reply = self.tell(reply, own.clone());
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

/// `call`, with `prefix` on the keys it names, or `None` when it is of more
/// than keys.
fn placed(prefix: &Prefix, call: Call) -> Option<Call> {
    Some(match call {
        Call::Begin => Call::Begin,
        Call::Get { at, key } => Call::Get {
            at,
            key: prefix.key(&key),
        },
        Call::Latest(keys) => Call::Latest(keys.iter().map(|key| prefix.key(key)).collect()),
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
        Call::Propose(command) => Call::Propose(prefix.command(command)?),
        // The first reads the newest of a crash fault tolerant shard, and
        // `Home::scan` places the second.
        Call::LatestRange(_)
        | Call::Scan { .. }
        | Call::LatestRanking(_)
        | Call::LatestIndexing(_)
        | Call::LatestSlice(..)
        | Call::LatestGraph(_)
        | Call::AsOf(_)
        | Call::Moving(_)
        | Call::Fate(_)
        | Call::Await { .. }
        | Call::Submit(_)
        | Call::Status { .. }
        | Call::Watch { .. }
        | Call::Certified(_)
        | Call::Txn(..)
        | Call::Deliver(..)
        | Call::Grounded(..)
        | Call::Listed(_)
        | Call::Successions(_)
        | Call::Reshaped
        | Call::Search(_)
        | Call::Route(_)
        | Call::Procedures
        | Call::Query(_)
        | Call::Face(_)
        | Call::Readiness(_)
        | Call::Rehearse(_)
        | Call::Hold(_)
        | Call::Chunk(_)
        | Call::Digests(_)
        | Call::Accept { .. }
        | Call::Witness { .. }
        | Call::Run(_) => return None,
    })
}

/// `reply`, with `prefix` off the keys it names, and `own` in place of the
/// shard it is of; `None` when it names a key without the prefix, or answers
/// nothing that [`placed`] asks.
fn told(prefix: &Prefix, reply: Reply, own: Shard) -> Option<Reply> {
    let entry = |(key, value): KeyValue| Some((prefix.strip(&key)?.to_vec(), value));
    Some(match reply {
        Reply::Begun { at, .. } => Reply::Begun { shard: own, at },
        Reply::Entries(entries) => {
            Reply::Entries(entries.into_iter().map(entry).collect::<Option<_>>()?)
        }
        Reply::Locked(locks) => {
            let on = |(key, lock): (Vec<u8>, _)| Some((prefix.strip(&key)?.to_vec(), lock));
            Reply::Locked(locks.into_iter().map(on).collect::<Option<_>>()?)
        }
        Reply::Parcel(Some(parcel)) => Reply::Parcel(Some(prefix.parcel(parcel)?)),
        Reply::Applied(outcome) => Reply::Applied(prefix.outcome(outcome)?),
        Reply::Refused(abort) => Reply::Refused(prefix.abort(abort)?),
        same @ (Reply::Parcel(None)
        | Reply::Value(_)
        | Reply::Values(..)
        | Reply::NotLeader(_)
        | Reply::Discarded(_)
        | Reply::NoReplica
        | Reply::Failed(_)
        | Reply::Status(_)) => same,
        Reply::Map { .. }
        | Reply::Ranked(_)
        | Reply::Indexed(_)
        | Reply::Slice(_)
        | Reply::Graph(_)
        | Reply::AsOf(_)
        | Reply::Unsettled(_)
        | Reply::Beside(..)
        | Reply::Fate(_)
        | Reply::Moved(_)
        | Reply::Misrouted(_)
        | Reply::Statuses(_)
        | Reply::Found(..)
        | Reply::Judged(_)
        | Reply::Routed(_)
        | Reply::Procedures(_)
        | Reply::Face(_)
        | Reply::Readiness(_)
        | Reply::Rehearsed(_)
        | Reply::Held(_)
        | Reply::Chunk(_)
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

/// Why a namespace is not opened, or not erased.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Unopened {
    /// The client was given no directory, or not the charter of the shard
    /// the directory places the namespace on.
    #[error("no charter leads to where the namespace is")]
    Unanchored,
    /// The client signs nothing, so that the namespace would be no one's.
    #[error("only a client that signs opens or erases a namespace")]
    Unsigned,
    /// The members of the directory, or of the shard, did not answer.
    #[error("too few members answered")]
    Unanswered,
    /// The name is another's.
    #[error("the name is taken")]
    Taken,
    /// No namespace goes by the name.
    #[error("no namespace goes by the name")]
    Unnamed,
    /// The directory did not do it.
    #[error("the directory refused")]
    Refused,
    /// The directory lists the namespace, but its shard has not run the
    /// errands before it yet: it will, without this client.
    #[error("the namespace is listed, and its shard is to open it still")]
    Pending,
}

/// Why a client resolves a namespace's name to none.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Unresolved {
    /// Nothing the client asked names it.
    #[error("no namespace goes by the name")]
    Unnamed,
    /// Only a region meta tells of it, a Byzantine fault tolerant one:
    /// neither a charter nor the global meta shard vouches for its
    /// committee.
    #[error("no charter vouches for the namespace's committee")]
    Unanchored,
    /// The global meta shard's members, or the nodes of the region meta,
    /// did not answer.
    #[error("no registry that may name it answered")]
    Unanswered,
}

impl From<Unresolved> for Unopened {
    fn from(unresolved: Unresolved) -> Self {
        match unresolved {
            Unresolved::Unanchored => Self::Unanchored,
            Unresolved::Unnamed => Self::Unnamed,
            Unresolved::Unanswered => Self::Unanswered,
        }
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

/// What a shard is read at: the committee that keeps it, and a version.
pub(super) type At = (BTreeSet<NodeId>, Version);

/// What finding, opening and erasing namespaces that share shards asks of
/// the client.
pub(super) trait Lodges: Shards {
    /// The directory it was given, if any.
    fn directory(&self) -> Option<ShardId>;

    /// Whom it signs as, if it signs.
    fn writer(&self) -> Option<Principal>;

    /// The committee that keeps `shard` now, and a version to read it at:
    /// `at`, or else one that the committee reached.
    fn begun(
        &self,
        shard: ShardId,
        at: Option<Version>,
    ) -> impl Future<Output = Result<At, Unresolved>> + Send;

    /// What `shard` held at `at` under `key`, or `None` when its members do
    /// not answer.
    fn value(
        &self,
        shard: ShardId,
        at: &At,
        key: Vec<u8>,
    ) -> impl Future<Output = Option<Option<Vec<u8>>>> + Send;

    /// What proves to other shards that `shard` holds a key in `span`, or
    /// `None` when it holds none, or no member of it proves any.
    fn proof(&self, shard: ShardId, span: Span) -> impl Future<Output = Option<Grounds>> + Send;

    /// Has `shard`, which rules of its own govern, take the bytes of
    /// `command`, on `grounds` if any: the reply once it settled.
    fn submit(
        &self,
        shard: ShardId,
        command: Vec<u8>,
        grounds: Option<&Grounds>,
    ) -> impl Future<Output = Option<Reply>> + Send;

    /// Routes the namespace named `name` from now on to where `home` says:
    /// its id here.
    ///
    /// # Errors
    ///
    /// When it believes no committee of the shard there.
    fn house(&self, name: &NamespaceName, home: Home) -> Result<NamespaceId, Unresolved>;
}

/// A client that finds, opens and erases namespaces that share shards, in the
/// directory it was given.
pub(super) struct Lodging<'client, C> {
    client: &'client C,
}

impl<'client, C: Lodges> Lodging<'client, C> {
    /// What `client` finds and opens.
    pub(super) const fn new(client: &'client C) -> Self {
        Self { client }
    }

    /// The namespace named `name`, as the directory lists it at version
    /// `at`, or as it does now; `None` when it lists none by the name, or
    /// the client was given no directory.
    async fn looked_up(
        &self,
        name: &NamespaceName,
        at: Option<Version>,
    ) -> Result<Option<(Tenant, Listed)>, Unresolved> {
        let Some(directory) = self.client.directory() else {
            return Ok(None);
        };
        let at = self.client.begun(directory, at).await?;
        let number = Tenants::name_key(name);
        let number = self.client.value(directory, &at, number).await;
        let Some(number) = number.ok_or(Unresolved::Unanswered)? else {
            return Ok(None);
        };
        let tenant = Tenants::number(&number).map_err(|_| Unresolved::Unanswered)?;
        let entry = Tenants::entry_key(tenant);
        let entry = self.client.value(directory, &at, entry).await;
        let entry = entry.flatten().ok_or(Unresolved::Unanswered)?;
        let listed = Listed::from_bytes(&entry).map_err(|_| Unresolved::Unanswered)?;
        Ok(Some((tenant, listed)))
    }

    /// Routes the namespace named `name` from now on to the shard it shares,
    /// if the directory lists one that is not being erased: its id here.
    pub(super) async fn lodged(
        &self,
        name: &NamespaceName,
    ) -> Result<Option<NamespaceId>, Unresolved> {
        match self.looked_up(name, None).await? {
            Some((tenant, listed)) if listed.phase() == Phase::Open => {
                let home = Home::new(tenant, listed.shard());
                self.client.house(name, home).map(Some)
            }
            _ => Ok(None),
        }
    }

    /// Opens the namespace named `name`, as the client's own `open` tells.
    pub(super) async fn open(&self, name: &NamespaceName) -> Result<NamespaceId, Unopened> {
        let (directory, owner) = self.owned()?;
        let at = self
            .ask_directory(directory, &Ask::Open(name.clone()))
            .await?;
        let listed = self.looked_up(name, at).await?;
        let (tenant, listed) = listed.ok_or(Unopened::Refused)?;
        if listed.owner() != owner || listed.phase() != Phase::Open {
            return Err(Unopened::Taken);
        }
        let home = Home::new(tenant, listed.shard());
        let id = self.client.house(name, home)?;
        self.errands(directory, &listed).await?;
        Ok(id)
    }

    /// Erases the namespace named `name`, as the client's own `erase` tells.
    pub(super) async fn erase(&self, name: &NamespaceName) -> Result<(), Unopened> {
        let (directory, owner) = self.owned()?;
        let listed = self.looked_up(name, None).await?;
        let (tenant, listed) = listed.ok_or(Unopened::Unnamed)?;
        if listed.owner() != owner {
            return Err(Unopened::Taken);
        }
        if listed.phase() == Phase::Open {
            let erased = self.ask_directory(directory, &Ask::Erase(tenant)).await?;
            let _at = erased.ok_or(Unopened::Refused)?;
        }
        Ok(())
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

    /// Brings the shard of `listed` its errands, until it ran the one that
    /// opens the namespace. Others may bring the same meanwhile: one that is
    /// brought twice runs once.
    async fn errands(&self, directory: ShardId, listed: &Listed) -> Result<(), Unopened> {
        let mut pauses = pauses();
        let mut at = None;
        for _ in 0..MOST_STEPS {
            let ran = self.ran(listed.shard(), at).await?;
            if ran.is_some_and(|ran| ran > listed.opened()) {
                return Ok(());
            }
            at = match ran {
                Some(ran) => self.bring(directory, (listed.shard(), ran)).await,
                None => None,
            };
            if at.is_none() && !self.waited(&mut pauses).await {
                break;
            }
        }
        Err(Unopened::Pending)
    }

    /// Waits as long as the next of `pauses` says; whether there was one.
    async fn waited(&self, pauses: &mut Pauses) -> bool {
        match pauses.next() {
            Some(pause) => {
                self.client.pause(pause).await;
                true
            }
            None => false,
        }
    }

    /// How many errands `shard` ran, at version `at` or now; `None` when its
    /// members do not tell.
    async fn ran(&self, shard: ShardId, at: Option<Version>) -> Result<Option<u64>, Unopened> {
        let at = match self.client.begun(shard, at).await {
            Err(Unresolved::Unanswered) => return Ok(None),
            begun => begun?,
        };
        let count = self.client.value(shard, &at, Errand::COUNT.to_vec());
        let count = count.await;
        Ok(count.and_then(|count| Errand::ran_by(count.as_deref())))
    }

    /// Has `shard` run a step of the errand at `place` that `directory` asks
    /// of it: the version it did at, or `None` when it did not.
    async fn bring(&self, directory: ShardId, (shard, place): (ShardId, u64)) -> Option<Version> {
        let key = Errand::key(shard, place);
        let after = End::Before([&key[..], &[0]].concat());
        let asked = self.client.proof(directory, Span::new(key, after)?);
        let asked = asked.await?;
        let reply = self.client.submit(shard, Vec::new(), Some(&asked));
        committed(&reply.await?)
    }
}

#[cfg(test)]
mod tests;
