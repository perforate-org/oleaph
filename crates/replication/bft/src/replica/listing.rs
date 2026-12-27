//! A shard that follows a registry: the terms it learns from another
//! shard's proofs, with no signature of its own committee.
//!
//! The global meta shard keeps a registry of every BFT shard's committee
//! and of the namespaces each shard takes the word of. A shard whose
//! terms follow it believes what the registry's committee certified: a
//! [`Listed`] order carries proofs of the registry's keys, each with the
//! registry committee's certificate of the state it shows, and the ledger
//! checks them against the committee its terms name for the registry, as
//! it applies the order. A proof is its own grounds, so any member may
//! offer one, and none needs the committee to sign.
//!
//! The registry's keys are its own concern: a [`Directory`] reads them.
//! The terms move on only to a later version of the registry, so a stale
//! proof never takes back what a newer one made.

use std::fmt;
use std::io::{self, Write};
use std::sync::Arc;

use oleaph_codec::{DecodeError, Reader};
use oleaph_shard::{FieldedShard, Shard, ShardId, ShardState, Split};
use oleaph_storage::{Fielded, KvState, KvStateOn, Span, Window};

use super::certified::{Certified, Keys, Unproved};
use super::pieces::Piece;
use super::rules::Disallowed;
use super::rules::apps::Apps;
use super::rules::grounds::Grounds;
use super::terms::{Granted, Peers, Terms};
use crate::checkpoint::{Framed, Succession};
use crate::committee::{Vouchers, Weight};
use crate::order::Order;
use crate::rejection::{Rejection, Undone};
use crate::view::Epoch;
use crate::wire::{put_count, read_count};

/// Keys of a shard and their values, in key order.
pub type Entries = Vec<(Vec<u8>, Vec<u8>)>;

/// The most proofs one [`Listed`] order holds.
const MAX_PROOFS: usize = 16;

/// How a shard reads the registry it follows: which of its keys to prove,
/// and what they say of the shard.
///
/// Every replica of the shard must hold the same directory, and it must
/// read alike on every replica: from the keys alone, with no clock, no
/// randomness and no I/O.
pub trait Directory: fmt::Debug + Send + Sync {
    /// The spans of the registry's keys that say what `here` believes and
    /// takes the word of, in order, each proved apart.
    fn spans(&self, here: ShardId) -> Vec<Span>;

    /// What `entries`, the registry's keys in [`Directory::spans`] in key
    /// order, list for `here`.
    ///
    /// # Errors
    ///
    /// When they do not read as the registry's.
    fn list(&self, here: ShardId, entries: &[(Vec<u8>, Vec<u8>)]) -> Result<Listing, Disallowed>;
}

/// What a registry lists for a shard, at one version of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listing {
    version: u64,
    peers: Peers,
    granted: Granted,
    births: Vec<Birth>,
}

/// A shard that a listing records to have come of the one it is for, and
/// what the registry grants it at the listing's version.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Birth {
    issue: Issue,
    /// The version from which the registry records it, if that is what
    /// tells a shard that followed since that it did its part; a split
    /// tells by the epoch of the span.
    since: Option<u64>,
    granted: Granted,
}

/// How a shard comes of another.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Issue {
    /// By this split of its span.
    Split(Split),
    /// Founded beside it, by its committee, with no key of its.
    Founded(ShardId),
}

impl Issue {
    /// The new shard.
    const fn shard(&self) -> ShardId {
        match self {
            Self::Split(split) => split.right(),
            Self::Founded(shard) => *shard,
        }
    }
}

impl Listing {
    /// At the registry's `version`: the shards whose proofs to believe,
    /// `peers`, and the namespaces whose word to take and who feeds the
    /// shard, `granted`. Whatever it says of the registry's own committee, a
    /// shard goes on believing the one it believed, which certified it.
    #[must_use]
    pub const fn new(version: u64, peers: Peers, granted: Granted) -> Self {
        Self {
            version,
            peers,
            granted,
            births: Vec::new(),
        }
    }

    /// The same listing, which also records `split` of the shard's span,
    /// after the splits it records already: the shard splits so, if its
    /// span is in the split's epoch by then. The new shard starts with
    /// `granted`, what the registry lists for it at the same version,
    /// which need not be what it lists for this shard: the new shard's
    /// leaves and feeds may change before this shard follows the split.
    #[must_use]
    pub fn splitting(mut self, split: Split, granted: Granted) -> Self {
        self.births.push(Birth {
            issue: Issue::Split(split),
            since: None,
            granted,
        });
        self
    }

    /// The same listing, which also records that the shard's committee
    /// founded `shard` beside it, as it does from the registry's version
    /// `since` on: one that followed only an earlier version founds it now.
    #[must_use]
    pub fn founding(mut self, shard: ShardId, since: u64) -> Self {
        self.births.push(Birth {
            issue: Issue::Founded(shard),
            since: Some(since),
            granted: Granted::default(),
        });
        self
    }

    /// The registry's version it is of.
    #[must_use]
    pub const fn version(&self) -> u64 {
        self.version
    }

    /// The shards it records to have come of the one it is for.
    fn issue(&self) -> Vec<ShardId> {
        self.births
            .iter()
            .map(|birth| birth.issue.shard())
            .collect()
    }

    /// Has `terms` follow it, once `bear` made each shard it records that
    /// came of this one since the version they follow, in the order it
    /// records them, and returns the registry's version; the terms stay as
    /// they were if one cannot be made.
    ///
    /// `bear` gets the terms the new shard starts on: `terms` following
    /// the same version, with the peers it lists and the namespaces it
    /// lists for the new shard.
    pub(crate) fn follow(
        self,
        terms: &mut Terms,
        mut bear: impl FnMut(&Issue, Terms) -> Result<(), Undone<Unlisted>>,
    ) -> Result<u64, Undone<Unlisted>> {
        let Self {
            version,
            peers,
            granted,
            births,
        } = self;
        let held = terms.following().map(|(_, held)| held);
        for birth in births {
            if birth.since.is_some_and(|since| held >= Some(since)) {
                continue;
            }
            let mut born = terms.clone();
            born.follow(version, peers.clone(), birth.granted);
            bear(&birth.issue, born)?;
        }
        terms.follow(version, peers, granted);
        Ok(version)
    }
}

/// What `listed` proves the registry `terms` follow lists for `here`, as
/// `directory` reads it, if it is of a later version than the terms
/// follow.
pub(crate) fn check(
    terms: &Terms,
    here: ShardId,
    listed: &Listed,
    directory: &dyn Directory,
) -> Result<Listing, Unlisted> {
    let listing = recorded(terms, here, listed, directory)?;
    match terms.following() {
        Some((_, held)) if listing.version <= held => Err(Unlisted::Stale(held)),
        Some(_) | None => Ok(listing),
    }
}

/// The shards that `listed` proves the registry `terms` follow records to
/// have come of `here`, as `directory` reads it, at whatever version.
pub(crate) fn issue_of(
    terms: &Terms,
    here: ShardId,
    listed: &Listed,
    directory: &dyn Directory,
) -> Result<Vec<ShardId>, Unlisted> {
    recorded(terms, here, listed, directory).map(|listing| listing.issue())
}

/// What `listed` proves the registry `terms` follow lists for `here`, as
/// `directory` reads it, at whatever version.
fn recorded(
    terms: &Terms,
    here: ShardId,
    listed: &Listed,
    directory: &dyn Directory,
) -> Result<Listing, Unlisted> {
    let (registry, vouchers) = registry(terms)?;
    listed.read(here, registry, vouchers, directory)
}

/// Proofs of a registry's keys, one for each span its [`Directory`]
/// names, all of one state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listed {
    proofs: Vec<Certified>,
}

impl Listed {
    /// `proofs`, unless there are more than 16.
    #[must_use]
    pub fn new(proofs: Vec<Certified>) -> Option<Self> {
        (proofs.len() <= MAX_PROOFS).then_some(Self { proofs })
    }

    /// The same proofs, as grounds a command stands on.
    #[must_use]
    pub fn into_grounds(self) -> Option<Grounds> {
        Grounds::new(self.proofs)
    }

    /// The order of it, as a block holds it.
    ///
    /// # Errors
    ///
    /// When a proof is too long for its prefix.
    pub fn order(&self) -> io::Result<Order> {
        let mut bytes = Vec::new();
        self.encode(&mut bytes)?;
        Ok(Order::List(bytes))
    }

    /// Writes the count of proofs, `u32`, then each.
    ///
    /// # Errors
    ///
    /// When `out` fails, or a proof is too long for its prefix.
    pub fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        put_count(out, self.proofs.len())?;
        self.proofs.iter().try_for_each(|proof| proof.encode(out))
    }

    /// Reads what [`Listed::encode`] wrote, all of `bytes`.
    ///
    /// # Errors
    ///
    /// When `bytes` hold more than 16 proofs, or anything else.
    pub fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        let mut reader = Reader::new(bytes);
        let count = read_count(&mut reader)?;
        if usize::try_from(count).map_or(true, |count| count > MAX_PROOFS) {
            return Err(DecodeError::Invalid);
        }
        let mut proofs = Vec::new();
        for _ in 0..count {
            proofs.push(Certified::decode(&mut reader)?);
        }
        reader.finish()?;
        Ok(Self { proofs })
    }

    /// What the registry `registry`, whose committee and domain are
    /// `vouchers`, lists for `here`, as `directory` reads the keys the
    /// proofs show.
    fn read(
        &self,
        here: ShardId,
        registry: ShardId,
        vouchers: &Vouchers,
        directory: &dyn Directory,
    ) -> Result<Listing, Unlisted> {
        let spans = directory.spans(here).into_iter();
        let windows: Vec<_> = spans.map(Window::from).collect();
        let entries = self.entries(registry, vouchers, &windows)?;
        directory.list(here, &entries).map_err(Unlisted::Disallowed)
    }

    /// The keys of the registry `registry`, whose committee and domain
    /// are `vouchers`, that each of `windows` asks for, in order, as the
    /// proofs show them, all of one state.
    ///
    /// # Errors
    ///
    /// When the proofs are not of `windows` of one state of the registry,
    /// or its committee did not certify them.
    pub fn entries(
        &self,
        registry: ShardId,
        vouchers: &Vouchers,
        windows: &[Window],
    ) -> Result<Entries, Unlisted> {
        if windows.len() != self.proofs.len() {
            return Err(Unlisted::Partial);
        }
        let mut entries = Vec::new();
        let mut at = None;
        for (window, certified) in windows.iter().zip(&self.proofs) {
            if certified.claimed() != registry {
                return Err(Unlisted::Stranger(certified.claimed()));
            }
            let vouched = certified
                .open(vouchers, Weight::Quorum)
                .map_err(Unlisted::Uncertified)?;
            let version = vouched.state().map_err(Unlisted::Unproved)?.version();
            if *at.get_or_insert(version) != version {
                return Err(Unlisted::Partial);
            }
            match vouched.keys(version, window).map_err(Unlisted::Unproved)? {
                Keys::Read(read) => entries.extend(read),
                Keys::Unreadable(_) | Keys::Misrouted(_) => return Err(Unlisted::Partial),
            }
        }
        Ok(entries)
    }
}

/// The registry `terms` follow, and what they believe of it.
fn registry(terms: &Terms) -> Result<(ShardId, &Vouchers), Unlisted> {
    let (registry, _held) = terms.following().ok_or(Unlisted::Unfollowed)?;
    let vouchers = terms.believes(registry);
    Ok((registry, vouchers.ok_or(Unlisted::Unknown(registry))?))
}

/// Has `terms` believe the committee that `succession` hands the registry
/// they follow to, and returns the epoch that decides there.
///
/// # Errors
///
/// When they follow no registry, or the committee they believe of it did not
/// end its epoch so.
pub(crate) fn succeed(terms: &mut Terms, succession: &Succession) -> Result<Epoch, Unlisted> {
    let (_, vouchers) = registry(terms)?;
    let next = succession.follow(vouchers);
    let next = next.map_err(Unlisted::Uncertified)?;
    let epoch = next.epoch();
    terms.succeed(next);
    Ok(epoch)
}

/// Why a shard does not take a [`Listed`] order.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Unlisted {
    /// The shard's terms follow no registry, or it reads none.
    #[error("the shard follows no registry")]
    Unfollowed,
    /// The terms name no committee for the registry they follow.
    #[error("the shard believes no committee of {0}")]
    Unknown(ShardId),
    /// A proof from another shard than the registry.
    #[error("a proof from {0}, which is not the registry")]
    Stranger(ShardId),
    /// A proof the registry's committee did not certify, or the word of
    /// another that its epoch ended.
    #[error("the committee believed of the registry did not say so: {0}")]
    Uncertified(Rejection),
    /// A proof that does not show what it claims.
    #[error("a proof does not show the registry's keys: {0}")]
    Unproved(Unproved),
    /// Proofs that do not show every span of one state.
    #[error("the proofs do not show the registry's keys at one version")]
    Partial,
    /// Keys that do not read as the registry's.
    #[error("the registry's keys do not read: {0}")]
    Disallowed(Disallowed),
    /// A version of the registry no later than the one the terms follow.
    #[error("the shard follows version {0} of the registry already")]
    Stale(u64),
    /// A split the registry records, which the shard cannot make while a
    /// transaction across shards is prepared in it.
    #[error("the shard holds a prepared transaction, and cannot split yet")]
    Locked,
    /// A split the registry records, which the shard cannot make while
    /// an import into it is open: the import's span could straddle the
    /// halves. It waits for the import to be sealed, abandoned or
    /// dropped at its deadline.
    #[error("an import into the shard is open, and it cannot split yet")]
    Importing,
}

/// What a shard reads the registry it follows by, if anything.
#[derive(Debug, Clone, Default)]
pub(crate) enum Directing {
    /// It reads no registry.
    #[default]
    Unread,
    /// It reads one by this directory.
    By(Arc<dyn Directory>),
}

impl Directing {
    /// The directory, if any.
    pub(crate) fn directory(&self) -> Option<&dyn Directory> {
        match self {
            Self::Unread => None,
            Self::By(directory) => Some(directory.as_ref()),
        }
    }
}

/// Alike when neither reads a registry, or both by the same directory.
impl PartialEq for Directing {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Unread, Self::Unread) => true,
            (Self::By(one), Self::By(another)) => {
                std::ptr::addr_eq(Arc::as_ptr(one), Arc::as_ptr(another))
            }
            (Self::Unread, Self::By(_)) | (Self::By(_), Self::Unread) => false,
        }
    }
}

impl Eq for Directing {}

/// The start of a shard a split made, or one founded beside another.
///
/// The ledger of the shard it came of hands it on: the keys from the
/// split on and the bodies of its apps, or nothing of a founded one, and the
/// terms that the other held once it followed the listing that recorded it.
///
/// Every member of the committee makes the same shard at the same block,
/// so every member hands on the same: the new shard's replicas start
/// alike, and their first state needs no certificate of its own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Parted {
    state: FieldedShard,
    apps: Apps,
    terms: Terms,
}

impl Parted {
    /// The new shard holding `state`, on `terms`, as a split hands it on,
    /// with no app installed.
    #[must_use]
    pub fn new(state: FieldedShard, terms: Terms) -> Self {
        Self {
            state,
            apps: Apps::new(),
            terms,
        }
    }

    /// `shard`, founded beside another, on `terms`: it holds nothing.
    pub(super) fn founded(shard: Shard, terms: Terms) -> Self {
        let state = ShardState::new(shard, KvState::default());
        Self::new(state.into_medium(), terms)
    }

    /// The same, with `apps` what it keeps for its apps.
    pub(super) fn with(self, apps: Apps) -> Self {
        Self { apps, ..self }
    }

    /// The same, for the shard `shard`, which holds every key of its
    /// namespace, on `terms`: `None` unless this one does too.
    #[must_use]
    pub fn renamed(self, shard: Shard, terms: Terms) -> Option<Self> {
        let state = self.state.renamed(shard)?;
        Some(Self {
            state,
            terms,
            ..self
        })
    }

    /// The new shard's id.
    #[must_use]
    pub const fn shard(&self) -> ShardId {
        self.state.shard().id()
    }

    /// The keys it starts with.
    #[must_use]
    pub const fn kv(&self) -> &KvStateOn<Fielded> {
        self.state.kv()
    }

    /// Who vouches for the new shard from its first epoch, as the
    /// registry listed it, if it did.
    #[must_use]
    pub fn vouchers(&self) -> Option<&Vouchers> {
        self.terms.believes(self.shard())
    }

    /// Writes it framed: its terms and what bodies its apps have as the first
    /// chunk, then their chunks, then the state in its chunks, as [`ShardState::chunks_after`] cuts it.
    ///
    /// # Errors
    ///
    /// When `out` fails or a key or value is too long for its prefix.
    pub fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        let mut own = Vec::new();
        self.terms.encode(&mut own)?;
        let apps = self.apps.split_off().cut(&mut own)?;
        let mut chunks = vec![own];
        chunks.extend(apps.into_iter().filter_map(Piece::into_fresh));
        for chunk in self.state.chunks_after(None) {
            chunks.push(chunk?.0);
        }
        out.write_all(&Framed::frame(&chunks)?)
    }

    /// Reads what [`Parted::encode`] wrote, all of `bytes`.
    ///
    /// # Errors
    ///
    /// When `bytes` hold anything else.
    pub fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        let mut chunks = Framed::read(bytes)?.chunks();
        let mut reader = Reader::new(chunks.next().ok_or(DecodeError::Truncated)?);
        let terms = Terms::decode(&mut reader)?;
        let apps = Apps::decode(&mut reader, &mut chunks)?;
        reader.finish()?;
        let state = ShardState::assemble(chunks)?.into_medium();
        Ok(Self::new(state, terms).with(apps))
    }

    /// The keys, what it keeps for its apps, and its terms.
    pub(super) fn into_parts(self) -> (FieldedShard, Apps, Terms) {
        (self.state, self.apps, self.terms)
    }
}

#[cfg(test)]
mod tests {
    use std::borrow::Cow;
    use std::collections::BTreeSet;
    use std::sync::Arc;

    use oleaph_shard::{Epoch, Shard, ShardId, ShardState, Split};
    use oleaph_storage::{
        Command, Deadline, Draft, End, KvState, NamespaceId, Prepare, Primary, Span, TxnId,
        Version, WriteBatch,
    };

    use super::{Directory, Listed, Listing, Unlisted};
    use crate::checkpoint::Succession;
    use crate::committee::Domain;
    use crate::fixture::Tick;
    use crate::fixture::{
        DOMAIN, certificate, change_to, closed_in, closed_to, ingress, order, vouchers,
    };
    use crate::order::Order;
    use crate::rejection::Rejection;
    use crate::replica::Parted;
    use crate::replica::certified::Certified;
    use crate::replica::feeds::Feeds;
    use crate::replica::rules::Disallowed;
    use crate::replica::terms::{Granted, Peers, Setting, Terms};
    use crate::replica::{Ledger, Settled};
    use crate::view::{Epoch as Term, Time};

    /// A registry whose keys under `dir/` list, at a version as many as
    /// they are, the shards `dir/found/<n>` name, each founded since
    /// version `n`, the namespaces `dir/mix/<n>` name, with `dir/peer`,
    /// shard 2 as a peer, and the splits `dir/split/<e>/<at>` name: of
    /// the span in epoch `e`, at `at`, to shard `8 + e`, which takes the
    /// word of the namespaces `dir/born/<n>` name.
    #[derive(Debug)]
    struct Toy;

    impl Directory for Toy {
        fn spans(&self, _here: ShardId) -> Vec<Span> {
            vec![Span::new("dir/", End::Before(b"dir0".to_vec())).unwrap()]
        }

        fn list(
            &self,
            _here: ShardId,
            entries: &[(Vec<u8>, Vec<u8>)],
        ) -> Result<Listing, Disallowed> {
            let peer = |(key, _): &&(Vec<u8>, Vec<u8>)| key.as_slice() == b"dir/peer";
            let split = |(key, _): &&(Vec<u8>, Vec<u8>)| key.starts_with(b"dir/split/");
            let known = [
                b"dir/peer".as_slice(),
                b"dir/split/",
                b"dir/mix/",
                b"dir/born/",
                b"dir/found/",
            ];
            if entries
                .iter()
                .any(|(key, _)| !known.iter().any(|prefix| key.starts_with(prefix)))
            {
                return Err(Disallowed::new("unknown key"));
            }
            let mixed = namespaces(entries, b"dir/mix/")?;
            let born = namespaces(entries, b"dir/born/")?;
            let peers = if entries.iter().any(|entry| peer(&entry)) {
                Peers::none().with(ShardId::new(2), vouchers())
            } else {
                Peers::none()
            };
            let splits = entries.iter().filter(split).map(|(key, _)| {
                let rest = key.strip_prefix(b"dir/split/").unwrap();
                let rest = std::str::from_utf8(rest).unwrap();
                let (epoch, at) = rest.split_once('/').unwrap();
                let epoch: u64 = epoch.parse().unwrap();
                Split::new(
                    at,
                    ShardId::new(epoch.checked_add(8).unwrap()),
                    Epoch::new(epoch),
                )
            });
            let version = u64::try_from(entries.len()).map_err(Disallowed::new)?;
            let listing = splits.fold(
                Listing::new(version, peers, Granted::new(mixed, Feeds::none())),
                |listing, made| listing.splitting(made, Granted::new(born.clone(), Feeds::none())),
            );
            let founded = namespaces(entries, b"dir/found/")?.into_iter();
            let founded = founded.map(|namespace| u64::from(namespace.get()));
            Ok(founded.fold(listing, |listing, since| {
                listing.founding(ShardId::new(since.saturating_add(20)), since)
            }))
        }
    }

    /// The namespaces `<prefix><n>` among `entries` name.
    fn namespaces(
        entries: &[(Vec<u8>, Vec<u8>)],
        prefix: &[u8],
    ) -> Result<BTreeSet<NamespaceId>, Disallowed> {
        entries
            .iter()
            .filter_map(|(key, _)| key.strip_prefix(prefix))
            .map(|n| {
                std::str::from_utf8(n)
                    .ok()
                    .and_then(|n| n.parse().ok())
                    .map(NamespaceId::new)
                    .ok_or_else(|| Disallowed::new("unknown key"))
            })
            .collect()
    }

    /// The registry, shard 1, holding `keys`.
    fn registry(keys: &[&str]) -> Ledger {
        let mut ledger = Ledger::new(ShardState::default());
        for (nonce, key) in keys.iter().enumerate() {
            let command = Command::Kv(WriteBatch::new().put(*key, "")).encode();
            let payload = command.unwrap().payload().to_vec();
            let nonce = u8::try_from(nonce).unwrap();
            let block = Tick::untimed(vec![order(&ingress(100, nonce, payload))]);
            let _settled = ledger.apply(&block, &vouchers());
        }
        ledger
    }

    /// The proofs of the toy's span of `ledger`, which nodes `by` say
    /// they applied, in `domain`.
    fn listed(ledger: &Ledger, by: [u64; 3], domain: Domain) -> Listed {
        let certificate = certificate(ledger, &by, domain, Time::new(1));
        let span = Toy.spans(ShardId::new(7)).remove(0);
        Listed::new(vec![Certified::new(
            ledger.prove_keys(&span).unwrap(),
            certificate,
        )])
        .unwrap()
    }

    /// Shard 7, which believes the registry's committee and follows it if
    /// `follows`.
    fn follower(terms: Terms) -> Ledger {
        let shard = Shard::new(
            NamespaceId::DEFAULT,
            ShardId::new(7),
            Span::new("", End::Unbounded).unwrap(),
            Epoch::ZERO,
        );
        Ledger::new(ShardState::new(shard, KvState::default()))
            .on(terms)
            .listed(Arc::new(Toy))
    }

    fn believing() -> Terms {
        Terms::first().with(Setting::Peer(
            ShardId::new(1),
            NamespaceId::DEFAULT,
            vouchers(),
        ))
    }

    /// What `ledger` makes of `listed`, alone in its next block.
    fn take(ledger: &mut Ledger, listed: &Listed) -> Settled {
        let block = Tick::untimed(vec![listed.order().unwrap().encode()]);
        ledger.apply(&block, &vouchers()).remove(0)
    }

    #[test]
    fn a_follower_takes_what_the_registry_lists_at_a_later_version() {
        let mut ledger = follower(believing().with(Setting::Follow(ShardId::new(1))));
        assert_eq!(ledger.terms().following(), Some((ShardId::new(1), 0)));
        let first = listed(&registry(&["dir/mix/3"]), [1, 2, 3], DOMAIN);
        assert_eq!(take(&mut ledger, &first), Settled::Listed(1, Vec::new()));
        assert_eq!(
            ledger.terms().to_string(),
            "0: on word, peer s1 of ns0, mix ns3, follow s1 at 1",
            "the registry's listing"
        );
        assert_eq!(
            take(&mut ledger, &first),
            Settled::Unlisted(Unlisted::Stale(1)),
            "once"
        );
        let later = listed(&registry(&["dir/mix/4", "dir/mix/5"]), [2, 3, 4], DOMAIN);
        assert_eq!(take(&mut ledger, &later), Settled::Listed(2, Vec::new()));
        assert_eq!(
            ledger.terms().to_string(),
            "0: on word, peer s1 of ns0, mix ns4, mix ns5, follow s1 at 2",
            "in place of the last"
        );
    }

    /// Shard 7 holding the keys `keys`, its span in `epoch`.
    fn holding(keys: &[&str], epoch: u64) -> Ledger {
        let shard = Shard::new(
            NamespaceId::DEFAULT,
            ShardId::new(7),
            Span::new("", End::Unbounded).unwrap(),
            Epoch::new(epoch),
        );
        let mut kv = KvState::default();
        let batch = keys
            .iter()
            .fold(WriteBatch::new(), |batch, key| batch.put(*key, *key));
        let _outcome = kv.apply(Version::new(1), Command::Kv(batch)).unwrap();
        Ledger::new(ShardState::new(shard, kv))
            .on(believing().with(Setting::Follow(ShardId::new(1))))
            .listed(Arc::new(Toy))
    }

    /// The keys `ledger` holds, and its shard.
    fn told(ledger: &Ledger) -> (Vec<Vec<u8>>, String) {
        let keys = ledger
            .kv()
            .keys()
            .map(Result::unwrap)
            .map(Cow::into_owned)
            .collect();
        (keys, ledger.shard().to_string())
    }

    #[test]
    fn a_new_shard_takes_the_word_the_registry_lists_for_it() {
        let mut ledger = holding(&["a", "m"], 0);
        // The new shard was mixed after the split, the shard it split
        // from never was.
        let mixed = registry(&["dir/born/5", "dir/mix/3", "dir/split/0/m"]);
        let Settled::Listed(3, parted) = take(&mut ledger, &listed(&mixed, [1, 2, 3], DOMAIN))
        else {
            panic!("not listed");
        };
        assert_eq!(
            ledger.terms().to_string(),
            "0: on word, peer s1 of ns0, mix ns3, follow s1 at 3"
        );
        let [right] = parted.as_slice() else {
            panic!("one new shard: {parted:?}");
        };
        assert_eq!(
            Ledger::born(right.clone()).unwrap().terms().to_string(),
            "0: on word, peer s1 of ns0, mix ns5, follow s1 at 3",
            "its own leaves, at the same version"
        );
    }

    #[test]
    fn a_shard_founds_each_the_directory_tells_of_since_it_followed_last() {
        let mut ledger = holding(&["a", "m"], 0);
        let taken = |follower: &mut Ledger, keys: &[&str]| {
            let proofs = listed(&registry(keys), [1, 2, 3], DOMAIN);
            let settled = take(follower, &proofs);
            assert!(matches!(settled, Settled::Listed(..)), "{settled:?}");
            let Settled::Listed(_, parted) = settled else {
                return Vec::new();
            };
            let mut found = Vec::new();
            for each in parted {
                let born = Ledger::born(each).unwrap();
                assert_eq!(told(&born).0, Vec::<Vec<u8>>::new(), "it holds none");
                found.push((born.shard().to_string(), born.terms().to_string()));
            }
            found
        };
        let first = taken(&mut ledger, &["dir/found/1", "dir/peer"]);
        let terms = "0: on word, peer s1 of ns0, peer s2, follow s1 at 2";
        assert_eq!(
            first,
            [("s21 [, ..) at e0 in ns0".to_owned(), terms.to_owned())]
        );
        assert_eq!(told(&ledger).0, [b"a".to_vec(), b"m".to_vec()], "all stay");
        // The one of the version it follows is founded, the next is not.
        let all = ["dir/found/1", "dir/found/2", "dir/found/3", "dir/peer"];
        let later: Vec<_> = taken(&mut ledger, &all)
            .into_iter()
            .map(|new| new.0)
            .collect();
        assert_eq!(later, ["s23 [, ..) at e0 in ns0"]);
        let every = ledger.issue_of(&listed(&registry(&all), [1, 2, 3], DOMAIN));
        assert_eq!(every, Ok([21, 22, 23].map(ShardId::new).to_vec()));
    }

    #[test]
    fn a_split_takes_the_leaves_of_the_partitions_it_hands_on() {
        let shard = Shard::new(
            NamespaceId::DEFAULT,
            ShardId::new(7),
            Span::new("", End::Unbounded).unwrap(),
            Epoch::new(0),
        );
        let mut state = ShardState::new(shard, KvState::default());
        let added = state.apply(
            Version::new(1),
            Command::Graph(oleaph_graph::Change::AddNode {
                vgp: oleaph_graph::Vgp::new(2),
                labels: Vec::new(),
            }),
        );
        assert!(added.is_ok(), "added");
        let mut ledger = Ledger::new(state)
            .on(believing().with(Setting::Follow(ShardId::new(1))))
            .listed(Arc::new(Toy));
        let before = ledger.attested();
        // A partition's keys sort after every other key: the right half
        // takes it.
        let once = registry(&["dir/split/0/m"]);
        let Settled::Listed(1, _parted) = take(&mut ledger, &listed(&once, [1, 2, 3], DOMAIN))
        else {
            panic!("not listed");
        };
        assert_ne!(ledger.attested(), before, "the graph went");
        assert_eq!(ledger.attested(), ledger.afresh(), "the tree follows");
    }

    #[test]
    fn a_follower_splits_its_span_as_the_registry_records() {
        let mut ledger = holding(&["a", "g", "m", "z"], 0);
        let twice = registry(&["dir/split/0/m", "dir/split/1/g"]);
        let Settled::Listed(2, parted) = take(&mut ledger, &listed(&twice, [1, 2, 3], DOMAIN))
        else {
            panic!("not listed");
        };
        assert_eq!(
            told(&ledger),
            (vec![b"a".to_vec()], ledger.shard().to_string()),
            "the keys before both splits stay"
        );
        assert!(ledger.shard().keys().contains(b"f"), "what is left");
        assert!(!ledger.shard().keys().contains(b"g"), "no longer its");
        assert_eq!(ledger.shard().epoch(), Epoch::new(2), "split twice");
        assert_eq!(ledger.attested(), ledger.afresh(), "the tree follows");
        for each in &parted {
            let mut bytes = Vec::new();
            each.encode(&mut bytes).unwrap();
            assert_eq!(Parted::decode(&bytes), Ok(each.clone()), "round trip");
        }
        assert_eq!(
            parted.iter().map(Parted::shard).collect::<Vec<_>>(),
            [ShardId::new(8), ShardId::new(9)]
        );
        let parted: Vec<_> = parted
            .into_iter()
            .map(Ledger::born)
            .map(Result::unwrap)
            .collect();
        let told: Vec<_> = parted.iter().map(told).collect();
        assert_eq!(
            told,
            [
                (
                    vec![b"m".to_vec(), b"z".to_vec()],
                    "s8 [m, ..) at e1 in ns0".to_owned()
                ),
                (vec![b"g".to_vec()], "s9 [g, m) at e2 in ns0".to_owned()),
            ],
            "each new shard's keys, earliest first"
        );
        let later = registry(&["dir/split/0/m", "dir/split/1/g", "dir/split/2/c"]);
        let Settled::Listed(3, again) = take(&mut ledger, &listed(&later, [1, 2, 3], DOMAIN))
        else {
            panic!("not listed");
        };
        assert_eq!(
            again.iter().map(Parted::shard).collect::<Vec<_>>(),
            [ShardId::new(10)],
            "only the split of the span in its epoch now"
        );
        assert_eq!(ledger.shard().epoch(), Epoch::new(3));
        // Every split the registry records, at a version past or not.
        let rights = |listed: &Listed| ledger.issue_of(listed);
        let (eight, nine) = (ShardId::new(8), ShardId::new(9));
        assert_eq!(
            rights(&listed(&twice, [1, 2, 3], DOMAIN)),
            Ok(vec![eight, nine])
        );
        assert_eq!(
            rights(&listed(&later, [1, 2, 3], DOMAIN)),
            Ok(vec![eight, nine, ShardId::new(10)])
        );
        let unfollowing = follower(believing());
        assert_eq!(
            unfollowing.issue_of(&listed(&later, [1, 2, 3], DOMAIN)),
            Err(Unlisted::Unfollowed),
            "a shard that follows no registry"
        );
    }

    #[test]
    fn a_follower_holding_a_prepared_transaction_splits_later() {
        let mut kv = KvState::default();
        let mut draft = Draft::new(kv.version());
        draft.put("z", "v");
        let prepare = Prepare::alone(
            TxnId::new(1),
            Primary::new(NamespaceId::DEFAULT, "z"),
            Deadline::ZERO,
            draft.into_part(NamespaceId::DEFAULT),
        );
        let _outcome = kv
            .apply(Version::new(1), Command::Prepare(prepare.unwrap()))
            .unwrap();
        let shard = Shard::whole(NamespaceId::DEFAULT, ShardId::new(7));
        let mut ledger = Ledger::new(ShardState::new(shard.clone(), kv))
            .on(believing().with(Setting::Follow(ShardId::new(1))))
            .listed(Arc::new(Toy));
        let once = registry(&["dir/split/0/m"]);
        assert_eq!(
            take(&mut ledger, &listed(&once, [1, 2, 3], DOMAIN)),
            Settled::Unlisted(Unlisted::Locked)
        );
        assert_eq!(ledger.shard(), &shard, "unsplit");
        assert_eq!(
            ledger.terms().following(),
            Some((ShardId::new(1), 0)),
            "nor followed, to take again once decided"
        );
    }

    #[test]
    fn a_follower_with_an_open_import_splits_later() {
        use crate::replica::imports::tests::{feeding, opening, parcels, signed};
        use crate::replica::{ImportId, ImportStep, Landing};

        let terms = believing().with(feeding());
        let mut ledger = follower(terms.with(Setting::Follow(ShardId::new(1))));
        let parcels = parcels(&[("a", "1")], 64);
        let open = ImportStep::Open(opening(1, Span::FULL, Landing::Fresh, &parcels));
        let shard = ledger.shard().clone();
        let block = Tick::untimed(vec![signed(&shard, 0, 1, &open)]);
        assert_eq!(
            ledger.apply(&block, &vouchers()),
            [Settled::Imported(ImportId::new(1))]
        );
        let once = registry(&["dir/split/0/m"]);
        assert_eq!(
            take(&mut ledger, &listed(&once, [1, 2, 3], DOMAIN)),
            Settled::Unlisted(Unlisted::Importing)
        );
        assert_eq!(ledger.shard(), &shard, "unsplit");
        let abandon = signed(&shard, 0, 2, &ImportStep::Abandon(ImportId::new(1)));
        let closing = Tick::untimed(vec![abandon]);
        let _abandoned = ledger.apply(&closing, &vouchers());
        assert!(
            matches!(
                take(&mut ledger, &listed(&once, [1, 2, 3], DOMAIN)),
                Settled::Listed(..)
            ),
            "once it is closed"
        );
    }

    #[test]
    fn a_member_sees_whether_the_shard_would_take_a_listing() {
        let mut ledger = follower(believing().with(Setting::Follow(ShardId::new(1))));
        let first = listed(&registry(&["dir/mix/3"]), [1, 2, 3], DOMAIN);
        assert_eq!(ledger.listing(&first), Ok(1), "a later version");
        assert_eq!(
            ledger.terms().following(),
            Some((ShardId::new(1), 0)),
            "unchanged by a look"
        );
        assert_eq!(take(&mut ledger, &first), Settled::Listed(1, Vec::new()));
        assert_eq!(
            ledger.listing(&first),
            Err(Unlisted::Stale(1)),
            "taken already"
        );
        let unread = Ledger::new(ShardState::default())
            .on(believing().with(Setting::Follow(ShardId::new(1))));
        assert_eq!(
            unread.listing(&first),
            Err(Unlisted::Unfollowed),
            "no directory"
        );
    }

    #[test]
    fn a_listing_has_a_fixed_encoding() {
        let listed = listed(&registry(&["dir/mix/3"]), [1, 2, 3], DOMAIN);
        let mut bytes = Vec::new();
        listed.encode(&mut bytes).unwrap();
        assert_eq!(Listed::decode(&bytes), Ok(listed), "round trip");
        assert_eq!(
            Listing::new(4, Peers::none(), Granted::default()).version(),
            4,
            "its version"
        );
    }

    #[test]
    fn a_follower_believes_only_the_registry_s_committee() {
        let registry = registry(&["dir/mix/3"]);
        let mut unfollowing = follower(believing());
        assert_eq!(
            take(&mut unfollowing, &listed(&registry, [1, 2, 3], DOMAIN)),
            Settled::Unlisted(Unlisted::Unfollowed),
            "terms that follow nothing"
        );
        let mut ledger = follower(believing().with(Setting::Follow(ShardId::new(1))));
        let elsewhere = listed(&registry, [1, 2, 3], Domain::new([2; 32]));
        assert!(
            matches!(
                take(&mut ledger, &elsewhere),
                Settled::Unlisted(Unlisted::Uncertified(_))
            ),
            "certified in another domain"
        );
        let own = listed(&follower(Terms::first()), [1, 2, 3], DOMAIN);
        assert_eq!(
            take(&mut ledger, &own),
            Settled::Unlisted(Unlisted::Stranger(ShardId::new(7))),
            "another shard's proof"
        );
        assert_eq!(
            take(&mut ledger, &Listed::new(Vec::new()).unwrap()),
            Settled::Unlisted(Unlisted::Partial),
            "no proof"
        );
        let mut strange = follower(Terms::first().with(Setting::Follow(ShardId::new(1))));
        assert_eq!(
            take(&mut strange, &listed(&registry, [1, 2, 3], DOMAIN)),
            Settled::Unlisted(Unlisted::Unknown(ShardId::new(1))),
            "no committee of the registry"
        );
        assert_eq!(ledger.terms().following(), Some((ShardId::new(1), 0)));
    }

    #[test]
    fn a_listing_reads_as_the_registry_s_or_not_at_all() {
        let mut ledger = follower(believing().with(Setting::Follow(ShardId::new(1))));
        assert!(
            matches!(
                take(
                    &mut ledger,
                    &listed(&registry(&["dir/what"]), [1, 2, 3], DOMAIN)
                ),
                Settled::Unlisted(Unlisted::Disallowed(_))
            ),
            "an unknown key"
        );
        assert_eq!(
            take(
                &mut ledger,
                &listed(&registry(&["dir/peer"]), [1, 2, 3], DOMAIN)
            ),
            Settled::Listed(1, Vec::new()),
        );
        assert_eq!(
            ledger.terms().to_string(),
            "0: on word, peer s1 of ns0, peer s2, follow s1 at 1",
            "the registry's committee, which the listing left out, and its peer"
        );
        let block = Tick::untimed(vec![Order::List(vec![1, 0, 0, 0]).encode()]);
        assert_eq!(
            ledger.apply(&block, &vouchers()),
            vec![Settled::Garbled],
            "proofs that do not decode"
        );
        assert_eq!(ledger.terms().following(), Some((ShardId::new(1), 1)));
    }

    #[test]
    fn a_follower_believes_whom_the_registry_s_committee_handed_it_to() {
        let mut ledger = follower(believing().with(Setting::Follow(ShardId::new(1))));
        let heed = |on: &mut Ledger, bytes: Vec<u8>| {
            let block = Tick::untimed(vec![Order::Succeed(bytes).encode()]);
            on.apply(&block, &vouchers()).remove(0)
        };
        let bytes = |succession: &Succession| {
            let mut written = Vec::new();
            succession.encode(&mut written).unwrap();
            written
        };
        let believed = |of: &Ledger| of.terms().believes(ShardId::new(1)).cloned();
        let next = [1, 2, 3, 5];
        let few = closed_in(DOMAIN, 1, &next, &[1, 2]);
        let short = Rejection::Short { have: 2, need: 3 };
        assert_eq!(
            heed(&mut ledger, bytes(&few)),
            Settled::Unlisted(Unlisted::Uncertified(short)),
            "fewer than a quorum"
        );
        let whole = bytes(&closed_to(1, &next));
        let longer = [whole.as_slice(), &[0]].concat();
        assert_eq!(heed(&mut ledger, longer), Settled::Garbled, "and more");
        assert_eq!(believed(&ledger), Some(vouchers()), "as before");

        let first = Term::new(1);
        assert_eq!(
            heed(&mut ledger, whole.clone()),
            Settled::Succeeded(first),
            "the word of a quorum"
        );
        let change = change_to(1, &next).change().clone();
        assert_eq!(believed(&ledger), Some(vouchers().after(&change)));
        let again = Rejection::OtherEpoch(first, first);
        assert_eq!(
            heed(&mut ledger, whole.clone()),
            Settled::Unlisted(Unlisted::Uncertified(again)),
            "once"
        );
        let old = listed(&registry(&["dir/mix/3"]), [1, 2, 3], DOMAIN);
        assert!(
            matches!(
                take(&mut ledger, &old),
                Settled::Unlisted(Unlisted::Uncertified(_))
            ),
            "the committee before lists nothing any more"
        );

        let heeds = |terms: Terms| heed(&mut follower(terms), whole.clone());
        assert_eq!(
            heeds(believing()),
            Settled::Unlisted(Unlisted::Unfollowed),
            "it follows none"
        );
        let blind = Terms::first().with(Setting::Follow(ShardId::new(1)));
        let unknown = Unlisted::Unknown(ShardId::new(1));
        assert_eq!(heeds(blind), Settled::Unlisted(unknown), "nor believes it");
    }

    #[test]
    fn ledgers_read_alike_only_by_the_same_directory() {
        let toy: Arc<dyn Directory> = Arc::new(Toy);
        let ledger = || Ledger::new(ShardState::default());
        assert_eq!(
            ledger().listed(Arc::clone(&toy)),
            ledger().listed(Arc::clone(&toy)),
            "the same directory"
        );
        assert_ne!(ledger().listed(Arc::clone(&toy)), ledger(), "none");
        assert_ne!(
            ledger().listed(toy),
            ledger().listed(Arc::new(Toy)),
            "another directory"
        );
    }

    #[test]
    fn listed_orders_hold_a_bounded_count_of_proofs() {
        let registry = registry(&[]);
        let one = listed(&registry, [1, 2, 3], DOMAIN);
        let proofs = vec![one.proofs[0].clone(); super::MAX_PROOFS.checked_add(1).unwrap()];
        assert_eq!(Listed::new(proofs.clone()), None, "too many");
        let mut many = Vec::new();
        Listed { proofs }.encode(&mut many).unwrap();
        assert!(Listed::decode(&many).is_err(), "too many to read");
        let most = vec![one.proofs[0].clone(); super::MAX_PROOFS];
        let mut full = Vec::new();
        Listed::new(most.clone())
            .unwrap()
            .encode(&mut full)
            .unwrap();
        assert_eq!(
            Listed::decode(&full),
            Ok(Listed { proofs: most }),
            "the most"
        );
        let Order::List(bytes) = one.order().unwrap() else {
            panic!("a list order")
        };
        assert_eq!(Listed::decode(&bytes), Ok(one));
    }
}
