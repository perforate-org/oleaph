//! Handing a span of keys, with the partitions of the graph that go with
//! it, from one shard to another, while both go on serving: the client is
//! the carrier `specs/handover/handover.qnt` models. Two Byzantine fault
//! tolerant shards take only the steps of the handover their registry holds
//! open for them, by the moment it names (`specs/convey/convey.qnt`).
//!
//! The carrier has the taker expect the span, and sends it what it misses
//! of the giver's [`Manifest`], again and again until little is left. Only
//! then has it the giver hold the span still, sends the rest, and makes
//! the span change hands as a transaction across the two shards, decided
//! at a key the giver keeps. Reads go on until that transaction commits;
//! writes to the span wait from when it is held still, for a few round
//! trips.
//!
//! Neither shard trusts the carrier: each compares what it holds with the
//! contents its part names. One that gives up halfway leaves nothing held
//! for good, as every step has a deadline past which whoever runs into it
//! has it aborted.

use std::time::Duration;

use oleaph_meta::Assurance;
use oleaph_shard::{Manifest, Missing, Shard, ShardId, SpaceId};
use oleaph_storage::{
    Abort, Command, Contents, Deadline, Decide, Decided, Decision, Draft, Hand, Handing, Moments,
    Outcome, Outline, Passage, Piece, Prepare, Primary, Span, TxnId, Unhanded, Version, Way,
};

use super::resolve::{decide, decision, proving, resolve_expired};
use super::{Prepared, lock_ttl, prepared};
use crate::remote::{Call, Moved, Moving, Reply};
use crate::shards::{Error, Shards};

/// How long the taker expects the span from when its carrier last said it
/// is at work.
const CARRY_TTL: Duration = Duration::from_secs(60);

/// How much of [`CARRY_TTL`] is left when the carrier says so again.
const CARRY_LEFT: Duration = Duration::from_secs(30);

/// How often the carrier looks at what the taker misses before it has the
/// span held still, however much is written there meanwhile.
const ROUNDS: u32 = 8;

/// How many pieces the taker may miss when the span is held still: each is
/// a round trip that writes wait for.
const FEW: usize = 4;

/// How many steps the giver may take to have the graph of the span in pages
/// of its own: each writes some thousand vertices and edges, so that no
/// shard's graph takes as many.
const APARTS: u32 = 1 << 20;

/// How often a step is tried that another transaction is in the way of.
const TRIES: u32 = 50;

/// How long the carrier waits before it tries a step again.
const PAUSE: Duration = Duration::from_millis(100);

/// Hands `span` of `space` over to the shard `to`, as
/// [`Coordinator::hand_over`].
pub(super) async fn hand_over(
    shards: &impl Shards,
    space: SpaceId,
    span: &Span,
    to: ShardId,
) -> Result<Version, Error> {
    let unmapped = || Error::Unmapped(space);
    if shards.assurance(space).ok_or_else(unmapped)? != Assurance::Cft {
        return Err(Error::Failed("only a cft shard hands keys over".to_owned()));
    }
    let from = shards.locate(space, span.start());
    let giver = begun(shards, from.ok_or_else(unmapped)?).await?;
    let taker = begun(shards, to).await?;
    let Some(after) = giver.hand_over(span, &taker) else {
        return Err(Error::Failed("the shards cannot hand it over".to_owned()));
    };
    let carrier = Carrier {
        shards,
        id: shards.next_txn(),
        assurance: Assurance::Cft,
        until: None,
        primary: Primary::new(space, after.from().start()),
        span: span.clone(),
        giver,
        taker,
    };
    carrier.run().await
}

/// Carries the keys of `conveyance`, as [`Coordinator::convey`].
#[cfg(feature = "bft")]
pub(super) async fn convey(
    shards: &impl Shards,
    space: SpaceId,
    conveyance: &oleaph_bft::Conveyance,
) -> Result<Version, Error> {
    let giver = begun(shards, conveyance.giver()).await?;
    let taker = begun(shards, conveyance.taker()).await?;
    let Some(after) = conveyance.handover(&giver, &taker) else {
        return Err(Error::Failed("the shards cannot hand it over".to_owned()));
    };
    let carrier = Carrier {
        shards,
        id: conveyance.id(),
        assurance: Assurance::Bft,
        until: Some(conveyance.until()),
        primary: Primary::new(space, after.from().start()),
        span: conveyance.span().clone(),
        giver,
        taker,
    };
    carrier.run().await
}

/// The shard `id`, as its leader holds it.
async fn begun(shards: &impl Shards, id: ShardId) -> Result<Shard, Error> {
    match shards.call(id, Call::Begin).await {
        Some(Reply::Begun { shard, .. }) => Ok(shard),
        Some(other) => Err(Error::of(other)),
        None => Err(Error::Unanswered),
    }
}

/// The client as it carries a span from one shard to another.
struct Carrier<'shards, S> {
    shards: &'shards S,
    /// The transaction that makes the span change hands, and where it is
    /// decided: a key the giver keeps.
    id: TxnId,
    primary: Primary,
    /// How both shards are kept.
    assurance: Assurance,
    /// The last moment a step may name, if the shards take none later.
    until: Option<Deadline>,
    span: Span,
    giver: Shard,
    taker: Shard,
}

/// How a shard took a step that other work may be in the way of.
enum Step<T> {
    Done(T),
    /// It is to be tried again, or else given up on with this error.
    Again(Error),
}

impl<S: Shards> Carrier<'_, S> {
    /// Carries the span over, or gives up on it.
    async fn run(&self) -> Result<Version, Error> {
        match self.carry().await {
            Ok(moments) => self.commit(moments).await,
            Err(error) => {
                let _settled: Option<Decided> = self.settle(Decision::Abort).await;
                Err(error)
            }
        }
    }

    /// The deadline of a step that is to take `length`.
    fn within(&self, length: Duration) -> Deadline {
        let deadline = self.shards.now().after(length);
        self.until.map_or(deadline, |until| until.min(deadline))
    }

    /// The deadline of what holds the span still.
    fn held(&self) -> Deadline {
        self.within(lock_ttl(self.assurance))
    }

    /// Brings the span to where it may change hands: both parts prepared,
    /// the moments to commit at.
    async fn carry(&self) -> Result<Moments, Error> {
        let mut expected = self.open().await?;
        for _ in 0..ROUNDS {
            let (_, missing) = self.compare().await?;
            let few = missing.len() <= FEW;
            for one in missing {
                expected = self.kept_open(expected).await?;
                self.stage(one).await?;
            }
            if few {
                break;
            }
        }
        let (contents, gave) = self.tried(|| self.give()).await?;
        let took = self.tried(|| self.take(contents)).await?;
        Ok(gave.and(took))
    }

    /// Has the taker expect the span: until when.
    async fn open(&self) -> Result<Deadline, Error> {
        let deadline = self.within(CARRY_TTL);
        self.tried(|| async move {
            let open = Hand::Open(self.passage(deadline));
            let opened = self.hand(&self.taker, open).await?;
            Ok(opened.map_or_else(Step::Again, |()| Step::Done(deadline)))
        })
        .await
    }

    /// Has the taker go on expecting the span, which it does until
    /// `expected`: until when it does now.
    async fn kept_open(&self, expected: Deadline) -> Result<Deadline, Error> {
        if self.within(CARRY_LEFT) >= expected {
            self.open().await
        } else {
            Ok(expected)
        }
    }

    /// Has the giver hold the span still, sends the taker the last of it,
    /// and prepares the giver's part: the contents it agreed to give, and
    /// the moments it may commit at.
    async fn give(&self) -> Result<Step<(Contents, Moments)>, Error> {
        let still = Hand::Still(self.passage(self.held()));
        if let Err(held) = self.hand(&self.giver, still).await? {
            return Ok(Step::Again(held));
        }
        let (contents, missing) = self.compare().await?;
        for one in missing {
            self.stage(one).await?;
        }
        // A transaction prepared before the span was held still may have
        // been decided since, and changed it.
        let gave = self.prepare(&self.giver, Way::Give, contents).await?;
        Ok(match gave {
            Step::Done(at) => Step::Done((contents, at)),
            Step::Again(error) => Step::Again(error),
        })
    }

    /// Prepares the taker's part: the moments it may commit at.
    async fn take(&self, contents: Contents) -> Result<Step<Moments>, Error> {
        self.prepare(&self.taker, Way::Take, contents).await
    }

    /// Commits at one of `moments`: the version of the giver that did.
    async fn commit(&self, moments: Moments) -> Result<Version, Error> {
        match self.settle(Decision::Commit(moments)).await {
            Some(Decided::Committed(at)) => Ok(at.version()),
            Some(Decided::Aborted | _) => Err(Error::Contended),
            None => Err(Error::Uncertain),
        }
    }

    /// Has the giver decide `proposed`, and the taker as it did: `None`
    /// when the giver did not say.
    async fn settle(&self, proposed: Decision) -> Option<Decided> {
        let deadline = self.held();
        let told = |said| Decide::new(self.id, self.primary.clone(), deadline, said);
        let (giver, taker) = ([self.giver.id()], [self.taker.id()]);
        // Neither commits on the carrier's word where a proof is to be had;
        // the giver needs none to abort.
        let grounds = match proposed {
            Decision::Commit(_) => proving(Some(self.assurance), &taker),
            Decision::Committed(_) | Decision::Abort | _ => &[],
        };
        let decided = decide(self.shards, self.giver.id(), told(proposed), grounds).await?;
        // A taker that does not answer has the transaction settled as any
        // that its coordinator left.
        let outcome = told(decision(decided));
        let of_giver = proving(Some(self.assurance), &giver);
        let _told: Option<Decided> = decide(self.shards, self.taker.id(), outcome, of_giver).await;
        Some(decided)
    }

    /// What the giver holds of the span now, and what the taker misses of
    /// it.
    async fn compare(&self) -> Result<(Contents, Vec<Missing>), Error> {
        let given = self.given().await?;
        let staged = self.manifest(&self.taker).await?;
        // Its graphs of the span are those staged, which are whole.
        let staged = staged.ok_or_else(|| Error::Failed("not staged whole".to_owned()))?;
        Ok((given.contents(), given.missing(&staged)))
    }

    /// What the giver holds of the span now. Partitions that are in a graph
    /// with others it has it put in one of their own first, a step at a
    /// time, for its other work goes on beside.
    async fn given(&self) -> Result<Manifest, Error> {
        for _ in 0..APARTS {
            if let Some(manifest) = self.manifest(&self.giver).await? {
                return Ok(manifest);
            }
            let apart = Hand::Apart(self.passage(self.held()));
            self.hand(&self.giver, apart).await??;
        }
        Err(Error::Failed("the span's graph is not cut out".to_owned()))
    }

    /// What `of` has of the span: `None` while it cannot tell.
    async fn manifest(&self, of: &Shard) -> Result<Option<Manifest>, Error> {
        match self.ask(of, Moving::Manifest(self.span.clone())).await? {
            Moved::Manifest(manifest) => Ok(Some(manifest)),
            Moved::Unready => Ok(None),
            Moved::Piece(_) => Err(Error::Failed("not a manifest".to_owned())),
        }
    }

    /// Sends the taker the piece `missing`, as the giver has it now. One
    /// the giver has no more is looked for again with the next manifest.
    async fn stage(&self, missing: Missing) -> Result<(), Error> {
        let piece = match missing {
            Missing::Whole(piece) => Some(piece),
            Missing::Cut(cutting) => match self.ask(&self.giver, Moving::Piece(cutting)).await? {
                Moved::Piece(piece) => piece,
                Moved::Manifest(_) | Moved::Unready => {
                    return Err(Error::Failed("not a piece".to_owned()));
                }
            },
        };
        let Some(piece): Option<Piece> = piece else {
            return Ok(());
        };
        self.hand(&self.taker, Hand::Stage(self.id, piece)).await?
    }

    async fn ask(&self, shard: &Shard, asked: Moving) -> Result<Moved, Error> {
        match self.shards.call(shard.id(), Call::Moving(asked)).await {
            Some(Reply::Moved(moved)) => Ok(*moved),
            Some(other) => Err(Error::of(other)),
            None => Err(Error::Unanswered),
        }
    }

    /// Has `shard` take `step`: the inner error when other work is in the
    /// way, resolved if its deadline passed.
    async fn hand(&self, shard: &Shard, step: Hand) -> Result<Result<(), Error>, Error> {
        let call = Call::Propose(Command::Hand(step));
        match self.shards.call(shard.id(), call).await {
            Some(Reply::Applied(Outcome::Committed(_))) => Ok(Ok(())),
            Some(Reply::Applied(Outcome::Aborted(abort))) => {
                self.in_the_way(shard, abort).await.map(Err)
            }
            Some(other) => Err(Error::of(other)),
            None => Err(Error::Unanswered),
        }
    }

    /// Prepares `shard`'s part, which goes `way` and names `contents`.
    async fn prepare(
        &self,
        shard: &Shard,
        way: Way,
        contents: Contents,
    ) -> Result<Step<Moments>, Error> {
        let part = |each| {
            let nothing = Draft::new(Version::ZERO).into_part(self.primary.space());
            nothing.handing(Handing::new(each, self.span.clone(), contents))
        };
        let digests: Vec<_> = [Way::Give, Way::Take]
            .into_iter()
            .filter_map(|each| part(each).digest().ok())
            .collect();
        let too_large = || Error::Failed("a part too large".to_owned());
        let outline = Outline::of(digests).ok_or_else(too_large)?;
        let deadline = self.held();
        let prepare = Prepare::new(self.id, self.primary.clone(), deadline, outline, part(way));
        let call = Call::Propose(Command::Prepare(prepare));
        match prepared(self.shards.call(shard.id(), call).await) {
            Prepared::Locked(moments) => Ok(Step::Done(moments)),
            Prepared::Aborted(abort) => self.in_the_way(shard, abort).await.map(Step::Again),
            Prepared::Refused | Prepared::Barred(_) => Err(Error::Contended),
            Prepared::TooLarge => Err(Error::TooLarge),
            Prepared::Unknown => Err(Error::Unanswered),
        }
    }

    /// Whether what `shard` refused for `abort` may pass if tried again:
    /// the error to give up with if no try is left, or now.
    async fn in_the_way(&self, shard: &Shard, abort: Abort) -> Result<Error, Error> {
        if matches!(abort, Abort::Held { .. } | Abort::Locked { .. }) {
            let _resolved: bool = resolve_expired(self.shards, shard.id(), &abort).await;
            return Ok(Error::Refused(abort));
        }
        if matches!(abort, Abort::Unhanded(Unhanded::Unlike | Unhanded::Busy)) {
            return Ok(Error::Refused(abort));
        }
        Err(Error::Refused(abort))
    }

    /// Tries `step` until nothing is in its way any more, a while at most.
    async fn tried<T, F: Future<Output = Result<Step<T>, Error>>>(
        &self,
        step: impl Fn() -> F,
    ) -> Result<T, Error> {
        let mut tries = 0..TRIES;
        loop {
            let error = match step().await? {
                Step::Done(done) => return Ok(done),
                Step::Again(error) => error,
            };
            if tries.next().is_none() {
                return Err(error);
            }
            self.shards.pause(PAUSE).await;
        }
    }

    /// The handover, its carrier at work until `deadline`.
    fn passage(&self, deadline: Deadline) -> Passage {
        Passage::new(self.id, self.primary.clone(), deadline, self.span.clone())
    }
}

#[cfg(test)]
mod tests;
