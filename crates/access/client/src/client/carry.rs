//! How a client carries a span of a crash fault tolerant namespace's keys
//! into a Byzantine fault tolerant shard, as the namespace's operator.
//!
//! It reads the span's values at one version, a parcel at a time, from
//! the shard that holds them, and then imports them into the shard that
//! holds the span on the other side: it opens an import that lists every
//! parcel's digest, stages each parcel, and seals, each step an ingress
//! the client signs. The committee takes the import only from a sender
//! a feed of its terms lets in, so the client signs as the operator.
//!
//! The span stays where it was until the move is decided: a transaction
//! across shards reads all of it and deletes every key it holds. The
//! client first stages each part it lands in and drafts it, which tells
//! it the part's digest; it then prepares the transaction on the shard
//! the span comes from, which locks the span against every write, and
//! readies each part under one outline that names them all. The primary,
//! where the transaction is decided, is the first shard the span lands
//! in: the client commits there once every part is ready, with the proof
//! that each other one is, and the decision is in that shard's ledger.
//! Every other part, and the shard the span comes from, follows the
//! decision: a commit lands each part and clears the span where it came
//! from; an abort drops each part and leaves the keys where they were.
//! The primary takes no commit past the deadline, and once it passed,
//! anyone may abort there what is still undecided, so a client that stops
//! halfway leaves no lock for good: the other parts and the shard the
//! span comes from follow that abort as they would any decision.
//!
//! A carriage that keeps the span where it came from copies it instead:
//! nothing locks it, and what lands is the span as it was at the version
//! the client read. Copied again later, landing as [`Landing::Patch`], it
//! stages only the parcels that changed since: the client asks the shard
//! it lands in which parcels it holds of the span, and stages the rest.
//! If the shard no longer holds one by the seal, the seal says how many
//! are missing, and the client stages those it skipped, and seals again.
//!
//! The span must lie within one shard on the side it comes from, or the
//! shard that holds its start refuses it: a span across shards is carried
//! a shard at a time.
//!
//! One import holds at most [`STAGED_BYTES`]: a larger span is carried in
//! pieces, one after another, each moved as above, whole or not at all,
//! so that a client that stops halfway leaves the pieces before moved and
//! the rest where it was. Before it carries a piece, the client asks the
//! committee on the other side to split the shard where the rest begins,
//! as [`divide`] does, so that each piece comes to hold a shard of its
//! own rather than one shard taking every piece before it splits; a piece
//! the shard refuses because a split cut its span is carried again into
//! the shards the split made.
//!
//! `specs/move/move.qnt` models it.

mod land;

use oleaph_bft::{
    Asking, Grounds, ImportId, ImportStep, Landing, STAGED_BYTES, Unimported, Vouchers,
};
use oleaph_shard::{NamespaceId, Shard, ShardId, ShardMap};
use oleaph_storage::{Abort, Decision, End, Outline, Parcel, Primary, Span, Version};

pub(crate) use self::land::Lands;
use self::land::{Drafted, Frozen, Importer, Target, freeze};
#[cfg(doc)]
use super::Client;
use crate::across::telling::caught_up_on;
use crate::remote::{Call, Progress, Reply};
use crate::shards::Shards;
use crate::signed::Signer;

/// The most parcels a client carries in one import: four times as many
/// as [`STAGED_BYTES`] holds of parcels the size a cut aims at.
const MOST_PARCELS: usize = 256;

/// What a client carries: a span of keys, from one namespace into
/// another, how it lands there, and how many bytes of keys and values it
/// carries at most in one piece.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Carriage {
    from: NamespaceId,
    into: NamespaceId,
    span: Span,
    landing: Landing,
    piece: u64,
    leaving: Leaving,
}

/// What becomes of a span where it came from, once it is carried.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Leaving {
    /// It is locked while it moves, and its keys are deleted once the
    /// import is sealed.
    Cleared,
    /// It stays as it is, and may change while it is copied.
    Kept,
}

impl Carriage {
    /// The values of `span` in the crash fault tolerant namespace `from`,
    /// carried into the same keys of the Byzantine fault tolerant
    /// namespace `into`, landing as `landing`.
    #[must_use]
    pub const fn new(from: NamespaceId, into: NamespaceId, span: Span, landing: Landing) -> Self {
        Self {
            from,
            into,
            span,
            landing,
            piece: STAGED_BYTES,
            leaving: Leaving::Cleared,
        }
    }

    /// The same carriage, as a copy: the span stays where it was, and
    /// lands as it was at the version the client read.
    #[must_use]
    pub const fn keeping(mut self) -> Self {
        self.leaving = Leaving::Kept;
        self
    }

    /// The same carriage, in pieces of at most `bytes` of keys and values
    /// each, or of [`STAGED_BYTES`], what one import holds, if that is
    /// less. A piece holds one parcel at least, however large.
    #[must_use]
    pub fn in_pieces_of(mut self, bytes: u64) -> Self {
        self.piece = bytes.min(STAGED_BYTES);
        self
    }

    /// The same carriage of `span`.
    fn of(&self, span: Span) -> Self {
        Self {
            span,
            ..self.clone()
        }
    }
}

/// A span a client carried: how many pieces, how many parcels it staged,
/// and of the last piece, the import that held it, sealed at a version of
/// the shard it landed in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Carried {
    import: ImportId,
    at: Version,
    read_at: Version,
    cleared: Option<Version>,
    pieces: u32,
    staged: u32,
}

impl Carried {
    /// How many pieces the span was carried in, each its own import.
    #[must_use]
    pub const fn pieces(&self) -> u32 {
        self.pieces
    }

    /// How many parcels the client staged, in every piece: fewer than the
    /// span holds when a patch found some held already.
    #[must_use]
    pub const fn staged(&self) -> u32 {
        self.staged
    }

    /// The import.
    #[must_use]
    pub const fn import(&self) -> ImportId {
        self.import
    }

    /// The version of the shard its values landed at.
    #[must_use]
    pub const fn at(&self) -> Version {
        self.at
    }

    /// The version of the shard they came from that they were read at.
    #[must_use]
    pub const fn read_at(&self) -> Version {
        self.read_at
    }

    /// The version of the shard they came from that deleted them there;
    /// `None` when the client was not told it did, and the lock waits for
    /// whoever resolves it.
    #[must_use]
    pub const fn cleared(&self) -> Option<Version> {
        self.cleared
    }
}

/// Why a client did not carry a span. Whatever it imported is dropped:
/// the shard it imports into writes nothing until the seal.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Uncarried {
    /// The client does not sign its writes.
    #[error("the client signs no writes")]
    Unsigned,
    /// The client knows no namespace of this id.
    #[error("no namespace {0} is known")]
    Unknown(NamespaceId),
    /// The namespace carried into is not one whose committee the client
    /// knows.
    #[error("{0} is not a bft namespace the client knows the committee of")]
    Unvouched(NamespaceId),
    /// The namespace carried from is Byzantine fault tolerant: its keys
    /// are not one operator's to move.
    #[error("{0} is byzantine fault tolerant: its keys are its committee's")]
    Unmovable(NamespaceId),
    /// The shard carried from did not lock the span, for the reason given:
    /// a key of it changed since the client read it, or another
    /// transaction holds one.
    #[error("the span did not lock: {0}")]
    Unfrozen(Abort),
    /// The span holds no key: there is nothing to carry.
    #[error("the span holds no key")]
    Empty,
    /// A step of the import is too large to sign.
    #[error("a step of the import is too large to sign")]
    Full,
    /// No shard answered in time, or not as one of its kind does.
    #[error("no shard answered")]
    Unanswered,
    /// The shard imported into refused a step, for the reason given.
    #[error("the shard refused the import: {0:?}")]
    Refused(Unimported),
    /// The shard imported into answered a step so.
    #[error("the shard answered {0:?}")]
    Answered(Box<Reply>),
}

/// What carries a carriage: a client that lands imports, knows where
/// the shards are, and signs.
pub(crate) trait Carries: Lands {
    /// The signer it signs each step of an import as, if it signs.
    fn signer(&self) -> Option<&Signer>;

    /// The shards of `namespace`, as it knows them.
    fn map(&self, namespace: NamespaceId) -> Option<ShardMap>;

    /// Who vouches for the state of the Byzantine fault tolerant shard
    /// `shard`, if it knows the shard as one.
    fn vouchers_of(&self, shard: ShardId) -> Option<Vouchers>;
}

/// Carries `carriage` through `client`, as [`Client::carry`]: a piece at
/// a time, while any of the span is left.
pub(super) async fn carry(
    client: &impl Carries,
    carriage: &Carriage,
) -> Result<Carried, Uncarried> {
    let mut rest = Some(carriage.span.clone());
    let mut last: Option<Carried> = None;
    let mut routes = Routes::AsKnown;
    while let Some(span) = rest.take() {
        let outcome = carry_piece(client, &carriage.of(span.clone())).await;
        match next(outcome, routes, last.as_ref()) {
            Next::Carried(carried, after) => {
                last = Some(carried);
                routes = Routes::AsKnown;
                rest = after;
            }
            // A client that learns nothing new finds the piece unfit once
            // more, and stops.
            Next::Relearn => {
                let _learnt: Vec<Shard> = client.refresh().await;
                routes = Routes::Relearnt;
                rest = Some(span);
            }
            Next::Done => {}
            Next::Stop(uncarried) => return Err(uncarried),
        }
    }
    last.ok_or(Uncarried::Empty)
}

/// Carries the first piece of `carriage` through `client`: what came of
/// it, and the span after it, if the piece is not the whole span.
async fn carry_piece(
    client: &impl Carries,
    carriage: &Carriage,
) -> Result<(Carried, Option<Span>), Uncarried> {
    let signer = client.signer().ok_or(Uncarried::Unsigned)?;
    let source = holder(client, carriage.from, &carriage.span)?;
    if client.vouchers_of(source.id()).is_some() {
        return Err(Uncarried::Unmovable(carriage.from));
    }
    let targets = targets(client, carriage)?;
    // The version read tells of all this client committed there.
    caught_up_on(client, source.id(), |_| true).await;
    let Some(Reply::Begun { at: read_at, .. }) = client.call(source.id(), Call::Begin).await else {
        return Err(Uncarried::Unanswered);
    };
    let (lots, after) = lots(client, (source.id(), read_at), carriage, targets).await?;
    let piece = match &after {
        Some(after) => {
            // Where the rest begins, so that it lands in a shard of its
            // own: a split refused leaves the rest to land where it may.
            let _asked = divide(client, &carriage.of(after.clone()), after.start()).await;
            let end = End::Before(after.start().to_vec());
            carriage.of(Span::new(carriage.span.start(), end).ok_or(Uncarried::Empty)?)
        }
        None => carriage.clone(),
    };
    let parcels = lots.iter().flat_map(|lot| &lot.parcels);
    // Nothing to clear and one shard to land in: the import alone is
    // all or none. Else it lands as a part of the transaction that clears
    // the span where it comes from, or of one that holds it still while
    // several shards land their parts.
    let landed = if let ([lot], Leaving::Kept) = (lots.as_slice(), piece.leaving) {
        seal(client, signer, &piece, lot.clone()).await?
    } else {
        let lots_parcels: Vec<Parcel> = parcels.cloned().collect();
        // Boxed: the steps across shards hold many replies at once.
        Box::pin(across(
            client,
            signer,
            (&source, read_at),
            (&piece, lots),
            &lots_parcels,
        ))
        .await?
    };
    let carried = Carried {
        import: landed.import,
        at: landed.at,
        read_at,
        cleared: landed.cleared,
        pieces: 1,
        staged: landed.staged,
    };
    Ok((carried, after))
}

/// Asks, through `client`, the committee of the shard that holds
/// `carriage`'s span on the other side to split it at `at`, as
/// [`Client::divide`].
pub(super) async fn divide(
    client: &impl Carries,
    carriage: &Carriage,
    at: &[u8],
) -> Result<(), Uncarried> {
    let signer = client.signer().ok_or(Uncarried::Unsigned)?;
    let shard = holder(client, carriage.into, &carriage.span)?;
    let vouchers = client.vouchers_of(shard.id());
    let vouchers = vouchers.ok_or(Uncarried::Unvouched(carriage.into))?;
    let target = Target::new(shard, &vouchers);
    let step = ImportStep::Divide(Asking::new(carriage.span.clone(), at));
    let importer = Importer::new(client, signer, &target);
    importer
        .step(&step, &Grounds::default())
        .await
        .map(|_taken| ())
}

/// The shard of `namespace` that holds the start of `span`, as `client`
/// knows it: the shard refuses a span it does not hold all of.
fn holder(client: &impl Carries, namespace: NamespaceId, span: &Span) -> Result<Shard, Uncarried> {
    client
        .map(namespace)
        .map(|map| map.locate(span.start()).clone())
        .ok_or(Uncarried::Unknown(namespace))
}

/// The shards of the namespace `carriage` goes into that hold some of
/// its span, as `client` knows them, each with the part it holds.
fn targets(client: &impl Carries, carriage: &Carriage) -> Result<Vec<(Target, Span)>, Uncarried> {
    let into = carriage.into;
    let map = client.map(into).ok_or(Uncarried::Unknown(into))?;
    map.parts(&carriage.span)
        .map(|(span, shard)| {
            let vouchers = client.vouchers_of(shard.id());
            let vouchers = vouchers.ok_or(Uncarried::Unvouched(into))?;
            Ok((Target::new(shard.clone(), &vouchers), span))
        })
        .collect()
}

/// What a carriage does once a piece came to an outcome.
#[derive(Debug, PartialEq, Eq)]
enum Next {
    /// It carried the span so far, and goes on with the rest, if any.
    Carried(Carried, Option<Span>),
    /// It learns where the shards are, and carries the piece again.
    Relearn,
    /// Nothing is left to carry.
    Done,
    /// It stops, for the reason given.
    Stop(Uncarried),
}

/// Where a carriage takes the shards to be.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Routes {
    /// As the client knew them when it carried the piece before.
    AsKnown,
    /// As it learnt them again since.
    Relearnt,
}

/// What a carriage does once a piece came to `outcome`, on `routes`,
/// and `before` what it carried so far.
fn next(
    outcome: Result<(Carried, Option<Span>), Uncarried>,
    routes: Routes,
    before: Option<&Carried>,
) -> Next {
    match (outcome, before) {
        (Ok((carried, after)), _) => {
            let (pieces, staged) = before.map_or((0, 0), |before| (before.pieces, before.staged));
            let pieces = pieces.saturating_add(1);
            let staged = staged.saturating_add(carried.staged);
            Next::Carried(
                Carried {
                    pieces,
                    staged,
                    ..carried
                },
                after,
            )
        }
        // A split on the other side cut the piece's span since the client
        // learnt where the shards are: learn again, once.
        (Err(Uncarried::Refused(Unimported::Unfit)), _) if routes == Routes::AsKnown => {
            Next::Relearn
        }
        // What is left once some pieces moved holds no key: done.
        (Err(Uncarried::Empty), Some(_)) => Next::Done,
        (Err(uncarried), _) => Next::Stop(uncarried),
    }
}

/// What a piece came to where it landed: the import that holds its
/// start, the version that wrote it there, the version that deleted it
/// where it came from, if it did, and how many parcels the client
/// staged.
struct Landed {
    import: ImportId,
    at: Version,
    cleared: Option<Version>,
    staged: u32,
}

/// Seals `lot` of `carriage` through `client`, which signs as `signer`.
async fn seal(
    client: &impl Lands,
    signer: &Signer,
    carriage: &Carriage,
    lot: Lot,
) -> Result<Landed, Uncarried> {
    let importer = Importer::new(client, signer, &lot.target);
    let landing = (&lot.span, carriage.landing);
    let sealed = importer.seal(landing, lot.parcels).await?;
    Ok(Landed {
        import: sealed.import(),
        at: sealed.at(),
        cleared: None,
        staged: sealed.staged(),
    })
}

/// Lands `lots` of `carriage`, read on `source` at `read_at`, through
/// `client`, which signs as `signer`, all or none, as one transaction
/// across shards decided at the first lot's shard, its primary: each
/// shard drafts its part, the shard the span comes from prepares its own,
/// each shard readies its part with the outline of them all, the primary
/// first, and the client then commits at the primary, or aborts once a
/// part was refused, and decides the other parts as the primary did. A
/// client told nothing of the primary's decision leaves the rest to
/// whoever resolves the transaction: the primary aborts what it holds
/// ready once the deadline passes undecided.
async fn across<'p, L: Lands>(
    client: &L,
    signer: &Signer,
    (source, read_at): (&Shard, Version),
    (carriage, lots): (&Carriage, Vec<Lot>),
    parcels: impl IntoIterator<Item = &'p Parcel>,
) -> Result<Landed, Uncarried> {
    let importers: Vec<_> = lots
        .iter()
        .map(|lot| Importer::new(client, signer, &lot.target))
        .collect();
    let mut drafted = Vec::new();
    for (importer, lot) in importers.iter().zip(&lots) {
        let landing = (&lot.span, carriage.landing);
        match importer.draft(landing, lot.parcels.clone()).await {
            Ok(draft) => drafted.push(draft),
            Err(uncarried) => {
                abandon(&importers, &drafted).await;
                return Err(uncarried);
            }
        }
    }
    let first = lots.first().ok_or(Uncarried::Empty)?;
    let primary = Primary::new(carriage.into, first.span.start());
    let frozen = match freeze(client, (source, read_at), (carriage, primary), parcels).await {
        Ok(frozen) => frozen,
        Err(uncarried) => {
            abandon(&importers, &drafted).await;
            return Err(uncarried);
        }
    };
    let outline = Outline::of(drafted.iter().map(Drafted::part)).ok_or(Uncarried::Full)?;
    let joining = frozen.joining(outline);
    let mut readied = Vec::new();
    // Past every part: see `specs/snapshot/snapshot.qnt`.
    let mut past = frozen.at().next();
    let mut refused = None;
    for (importer, draft) in importers.iter().zip(&drafted) {
        match importer.ready(draft.import(), &joining).await {
            Ok(at) => {
                past = past.max(at.moment().next());
                readied.push((importer, draft));
            }
            Err(uncarried) => {
                refused = Some(uncarried);
                break;
            }
        }
    }
    // What was refused, or came after, is not ready: it is dropped.
    let unready = readied.len();
    let rest = importers.get(unready..).unwrap_or_default();
    abandon(rest, drafted.get(unready..).unwrap_or_default()).await;
    let Some((&(at_primary, first_draft), others)) = readied.split_first() else {
        // Nothing is ready: the primary holds nothing to decide, and
        // never commits.
        let _cleared = frozen.decide(client, Decision::Abort).await;
        return Err(refused.unwrap_or(Uncarried::Unanswered));
    };
    // The primary commits once every part is ready, on the proofs that
    // they are; it aborts on none.
    let (decision, grounds) = match refused {
        None => {
            let shards: Vec<_> = others
                .iter()
                .map(|(importer, _)| importer.shard())
                .collect();
            (
                Decision::Commit(past),
                land::grounds(client, &shards, (frozen.id(), Progress::Prepared)).await,
            )
        }
        Some(_) => (Decision::Abort, Grounds::default()),
    };
    let decided = at_primary
        .settle(first_draft.import(), decision, grounds)
        .await;
    let at = match (refused, decided) {
        (None, Ok(Some(at))) => at,
        // The primary never commits what its sender did not: it aborts
        // past the deadline if this abort did not land.
        (Some(uncarried), _) => {
            let _cleared = frozen.decide(client, Decision::Abort).await;
            follow(
                client,
                (at_primary.shard(), others),
                &frozen,
                Decision::Abort,
            )
            .await;
            return Err(uncarried);
        }
        // How the primary decided, the client may not know: the rest is
        // left to whoever resolves the transaction.
        (None, Err(uncarried)) => return Err(uncarried),
        (None, Ok(None)) => return Err(Uncarried::Unanswered),
    };
    let committed = Decision::Committed(at.moment());
    let cleared = frozen.decide(client, committed).await;
    follow(client, (at_primary.shard(), others), &frozen, committed).await;
    let cleared = match carriage.leaving {
        Leaving::Cleared => Some(cleared.ok_or(Uncarried::Unanswered)?),
        Leaving::Kept => None,
    };
    let staged = drafted
        .iter()
        .map(Drafted::staged)
        .fold(0, u32::saturating_add);
    Ok(Landed {
        import: first_draft.import(),
        at: at.version(),
        cleared,
        staged,
    })
}

/// A part of a transaction across shards made ready: the importer that
/// readied it, and its draft.
type Readied<'i, 'a, L> = (&'i Importer<'a, L>, &'i Drafted);

/// Settles each of `others`' ready imports as the primary, `primary`
/// decided transaction `frozen`, on the proof of how it did.
async fn follow<L: Lands>(
    client: &L,
    (primary, others): (ShardId, &[Readied<'_, '_, L>]),
    frozen: &Frozen,
    decision: Decision,
) {
    if others.is_empty() {
        return;
    }
    let grounds = land::grounds(client, &[primary], (frozen.id(), Progress::Decided)).await;
    for (importer, draft) in others {
        let _settled = importer
            .settle(draft.import(), decision, grounds.clone())
            .await;
    }
}

/// Drops each import of `drafted`, each through its importer of
/// `importers`.
async fn abandon<L: Lands>(importers: &[Importer<'_, L>], drafted: &[Drafted]) {
    for (importer, draft) in importers.iter().zip(drafted) {
        importer.abandon(draft.import()).await;
    }
}

/// What lands in one shard: the shard, the part of the span it holds,
/// and the parcels of that part.
#[derive(Debug, Clone)]
struct Lot {
    target: Target,
    span: Span,
    parcels: Vec<Parcel>,
}

/// The lots of the first piece of `carriage`'s span, one for each of
/// `targets` that holds some key of it, as the crash fault tolerant
/// shard `source` held them at `at`, in key order, and the span after
/// the piece, if it is not the whole span: the keys from the first
/// parcel that did not fit on.
async fn lots(
    client: &impl Shards,
    (source, at): (ShardId, Version),
    carriage: &Carriage,
    targets: Vec<(Target, Span)>,
) -> Result<(Vec<Lot>, Option<Span>), Uncarried> {
    let mut lots: Vec<Lot> = Vec::new();
    let mut weight = 0_u64;
    let mut count = 0_usize;
    for (target, span) in targets {
        // A shard takes one span of an import at a time: the rest waits when
        // it would come to one it took a part of already.
        if lots.iter().any(|lot| lot.target.is_same(&target)) {
            return Ok((lots, Span::new(span.start(), carriage.span.end().clone())));
        }
        let mut lot = Lot {
            target,
            span: span.clone(),
            parcels: Vec::new(),
        };
        let mut rest = Some(span);
        while let Some(unread) = rest.take() {
            let call = Call::Parcel {
                at,
                span: unread.clone(),
            };
            let parcel = match client.call(source, call).await {
                Some(Reply::Parcel(Some(parcel))) => parcel,
                Some(Reply::Parcel(None)) => break,
                _ => return Err(Uncarried::Unanswered),
            };
            weight = weight.saturating_add(parcel.weight());
            count = count.saturating_add(1);
            if count > 1 && !fits(weight, count, carriage.piece) {
                let end = End::Before(parcel.first().to_vec());
                lots.extend(Span::new(lot.span.start(), end).map(|before| Lot {
                    span: before,
                    ..lot
                }));
                let after = Span::new(parcel.first(), carriage.span.end().clone());
                return Ok((lots, after));
            }
            // The keys after the parcel's last: the last key, then a zero.
            rest = Span::new([parcel.last(), &[0]].concat(), unread.end().clone());
            lot.parcels.push(parcel);
        }
        // A shard whose part of the span holds no key takes nothing.
        if !lot.parcels.is_empty() {
            lots.push(lot);
        }
    }
    if lots.is_empty() {
        return Err(Uncarried::Empty);
    }
    Ok((lots, None))
}

/// Whether `count` parcels of `weight` bytes in all fit one piece of at
/// most `piece` bytes, and one import.
const fn fits(weight: u64, count: usize, piece: u64) -> bool {
    weight <= piece && weight <= STAGED_BYTES && count <= MOST_PARCELS
}

#[cfg(test)]
mod tests {
    use futures_util::FutureExt as _;
    use oleaph_bft::{Committee, Domain, ImportId, Landing, STAGED_BYTES, Unimported, Vouchers};
    use oleaph_codec::{Reader, put_bytes};
    use oleaph_consensus::NodeId;
    use oleaph_crypto::{Algorithm, SigningKey};
    use oleaph_meta::Assurance;
    use oleaph_shard::{Epoch, NamespaceId, Shard, ShardId};
    use oleaph_storage::{Deadline, End, Lifetime, Parcel, Span, Stored, TxnId, Version};

    use super::{
        Carriage, Carried, MOST_PARCELS, Next, Routes, Target, Uncarried, fits, lots, next,
    };
    use crate::remote::{Call, Reply};
    use crate::shards::Shards;

    /// Who vouches for a shard that is imported into: any committee.
    fn vouchers() -> Vouchers {
        let key = SigningKey::from_seed(Algorithm::MlDsa65, [1; 32]);
        let members = [(NodeId::new(1), key.verifying_key())].into();
        Vouchers::new(
            oleaph_bft::Epoch::FIRST,
            Committee::new(members).unwrap(),
            Domain::new([1; 32]),
        )
    }

    /// A shard that holds the keys `b`, `h` and `n`, each in a parcel of
    /// its own.
    struct Holding;

    impl Shards for Holding {
        fn locate(&self, _namespace: NamespaceId, _key: &[u8]) -> Option<ShardId> {
            None
        }

        fn assurance(&self, _namespace: NamespaceId) -> Option<Assurance> {
            None
        }

        async fn refresh(&self) -> Vec<Shard> {
            Vec::new()
        }

        async fn call(&self, _shard: ShardId, call: Call) -> Option<Reply> {
            let Call::Parcel { span, .. } = call else {
                return None;
            };
            let held = ["b", "h", "n"].map(str::as_bytes);
            let first = held.into_iter().find(|key| span.contains(key));
            Some(Reply::Parcel(first.map(|key| {
                let mut encoded = 1_u64.to_le_bytes().to_vec();
                put_bytes(&mut encoded, key).unwrap();
                let value = Stored::new(b"v", Lifetime::Lasting).encode();
                put_bytes(&mut encoded, &value).unwrap();
                Parcel::decode(&mut Reader::new(&encoded)).unwrap()
            })))
        }

        fn now(&self) -> Deadline {
            Deadline::from_millis(1)
        }

        fn next_txn(&self) -> TxnId {
            TxnId::new(1)
        }
    }

    #[test]
    fn a_piece_ends_where_a_shard_it_goes_to_comes_again() {
        let span = |start: &str, end: &str| {
            Span::new(start, End::Before(end.as_bytes().to_vec())).unwrap()
        };
        let into = NamespaceId::new(1);
        let carriage = Carriage::new(NamespaceId::DEFAULT, into, span("a", "z"), Landing::Fresh);
        // Shard 1 holds the span on both sides of what shard 2 holds.
        let targets = [(1, "a", "g"), (2, "g", "m"), (1, "m", "z")].map(|(id, start, end)| {
            let part = span(start, end);
            let shard = Shard::new(into, ShardId::new(id), part.clone(), Epoch::ZERO);
            (Target::new(shard, &vouchers()), part)
        });
        let from = (ShardId::new(9), Version::new(1));
        let cut = lots(&Holding, from, &carriage, targets.to_vec()).now_or_never();
        let (piece, after) = cut.unwrap().unwrap();
        let spans: Vec<_> = piece.into_iter().map(|lot| lot.span).collect();
        assert_eq!(spans, [span("a", "g"), span("g", "m")], "each shard once");
        assert_eq!(after, Some(span("m", "z")), "the rest in the next piece");
    }

    #[test]
    fn a_piece_holds_a_parcel_at_least_and_ends_before_the_first_that_does_not_fit() {
        let span = |start: &str| Span::new(start, End::Before(b"z".to_vec())).unwrap();
        let into = NamespaceId::new(1);
        let whole = Carriage::new(NamespaceId::DEFAULT, into, span("a"), Landing::Fresh);
        let carriage = whole.in_pieces_of(1);
        let from = (ShardId::new(9), Version::new(1));
        let piece = |of: Span| {
            let shard = Shard::new(into, ShardId::new(1), of.clone(), Epoch::ZERO);
            let targets = vec![(Target::new(shard, &vouchers()), of.clone())];
            let cut = lots(&Holding, from, &carriage.of(of), targets).now_or_never();
            let (piece, after) = cut.unwrap().unwrap();
            let held: Vec<_> = piece
                .into_iter()
                .map(|lot| (lot.span, lot.parcels.len()))
                .collect();
            (held, after)
        };
        let first = Span::new("a", End::Before(b"h".to_vec())).unwrap();
        let cut = piece(span("a"));
        assert_eq!(cut, (vec![(first, 1)], Some(span("h"))), "one parcel");
        let last = piece(span("i"));
        assert_eq!(last, (vec![(span("i"), 1)], None), "what is left");
        assert_eq!(carriage.of(span("i")).span, span("i"), "the rest alone");
    }

    #[test]
    fn an_import_holds_as_many_bytes_and_parcels_as_the_shard_stages() {
        let piece = STAGED_BYTES;
        assert!(
            fits(STAGED_BYTES, MOST_PARCELS, piece),
            "as many as there may be"
        );
        assert!(!fits(STAGED_BYTES + 1, 1, u64::MAX), "a byte too many");
        assert!(!fits(1, MOST_PARCELS + 1, piece), "a parcel too many");
        assert!(fits(5, 1, 5), "a piece's worth");
        assert!(!fits(6, 1, 5), "a byte past the piece");
    }

    #[test]
    fn a_carriage_counts_its_pieces_and_learns_again_once_a_split_cut_one() {
        let piece = |at| Carried {
            import: ImportId::new(1),
            at: Version::new(at),
            read_at: Version::new(1),
            cleared: None,
            pieces: 1,
            staged: 3,
        };
        let rest = Span::new("m", End::Unbounded);
        let first = next(Ok((piece(5), rest.clone())), Routes::AsKnown, None);
        assert_eq!(first, Next::Carried(piece(5), rest), "the first");
        let second = next(Ok((piece(9), None)), Routes::Relearnt, Some(&piece(5)));
        let two = Carried {
            pieces: 2,
            staged: 6,
            ..piece(9)
        };
        assert_eq!(second, Next::Carried(two, None), "and the second");
        let three = next(Ok((piece(9), None)), Routes::AsKnown, Some(&two));
        assert!(
            matches!(
                three,
                Next::Carried(carried, None) if carried.pieces() == 3 && carried.staged() == 9
            ),
            "counted on"
        );
        let unfit = || Err(Uncarried::Refused(Unimported::Unfit));
        assert_eq!(
            next(unfit(), Routes::AsKnown, None),
            Next::Relearn,
            "learns"
        );
        assert_eq!(
            next(unfit(), Routes::Relearnt, None),
            Next::Stop(Uncarried::Refused(Unimported::Unfit)),
            "once"
        );
        assert_eq!(
            next(Err(Uncarried::Empty), Routes::AsKnown, Some(&two)),
            Next::Done
        );
        assert_eq!(
            next(Err(Uncarried::Empty), Routes::AsKnown, None),
            Next::Stop(Uncarried::Empty),
            "nothing to carry at all"
        );
        assert_eq!(
            next(Err(Uncarried::Unanswered), Routes::AsKnown, Some(&two)),
            Next::Stop(Uncarried::Unanswered)
        );
    }
}
