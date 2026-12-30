//! Shards of one space, each as it was at one moment, made to agree on
//! the transactions between them, and made one.
//!
//! Neither has a place in a shard's log: whoever takes states out of an
//! archive or a backup does this to them, before a shard starts from what
//! comes of it. Two who do it to the same states get the same.

use std::collections::BTreeMap;
use std::io;
use std::time::Duration;

use oleaph_graph::{Error as GraphError, Partitions};
use oleaph_storage::group::partitions;
use oleaph_storage::{
    Abort, Command, Deadline, Decide, Decided, Decision, Draft, Hand, Handing, Medium, Outcome,
    Outline, Passage, Prepare, Primary, Span, TxnId, Version, Way,
};

use crate::manifest::{Manifest, Missing};
use crate::state::{Applied, ShardStateOn};

/// The context of the id of the handover that joins a span.
const JOINING: &str = "oleaph 2026-12 a span joined to a shard";

/// How long that handover may take, on the clock of the shards, which stands
/// still meanwhile.
const WHILE: Duration = Duration::from_secs(60);

/// Why a shard was not joined to another.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Unjoined<E> {
    /// A key cannot be read or kept.
    #[error(transparent)]
    Medium(E),
    /// Both hold some keys, or they are of two spaces.
    #[error("the shards are not two parts of one space")]
    Astray,
    /// One of them holds a transaction across shards prepared:
    /// [`ShardStateOn::abandon`] lets go of those nobody decided.
    #[error("a transaction across shards is not decided")]
    Locked,
    /// The shard does not take the keys.
    #[error("the shard does not take the keys: {0}")]
    Refused(Box<Abort>),
    /// There is no room to write the graph of the keys apart, or it is
    /// damaged.
    #[error(transparent)]
    Graph(#[from] GraphError),
    /// A key or a value is too long for its prefix.
    #[error(transparent)]
    Io(#[from] io::Error),
}

/// Has each of `states`, the shards of a space as of one moment, decide
/// each part it holds prepared as any of them decided the transaction. Those
/// that none decided stay as they are.
///
/// Only a committed transaction commits anywhere, so a commit anywhere
/// decides it.
///
/// # Errors
///
/// When the medium of one fails.
pub fn settle<M: Medium>(states: &mut [&mut ShardStateOn<M>]) -> Result<(), M::Error> {
    let mut known = BTreeMap::<TxnId, Decision>::new();
    for (id, decided) in states.iter().flat_map(|state| state.kv().decisions()) {
        match decided {
            Decided::Committed(at) => {
                let _known = known.insert(id, Decision::Committed(at.moment()));
            }
            Decided::Aborted | _ => {
                let _seen: &mut Decision = known.entry(id).or_insert(Decision::Abort);
            }
        }
    }
    for state in states {
        state.told(|prepared| known.get(&prepared.id()).copied())?;
    }
    Ok(())
}

impl<M: Medium> ShardStateOn<M> {
    /// Drops what waits for another shard: each part prepared here of a
    /// transaction across shards, and each span on its way in or about to go.
    /// The other shards may never say what came of it.
    ///
    /// # Errors
    ///
    /// When the medium fails.
    pub fn abandon(&mut self) -> Result<(), M::Error> {
        self.told(|_| Some(Decision::Abort))?;
        let aborts: Vec<_> = self.kv().moving().withdrawals().collect();
        for abort in aborts {
            let _aborted = self.step(self.kv().now(), Command::Decide(abort))?;
        }
        Ok(())
    }

    /// Takes over all that `other` holds, a shard of the same space, as
    /// if it handed every key over: the newest value of each, its part of the
    /// graph, what it decided, and what it keeps for its apps. The clock is
    /// then at least at the other's.
    ///
    /// # Errors
    ///
    /// When this shard does not take the keys, which is then of no use.
    pub fn join(&mut self, other: &Self) -> Result<(), Unjoined<M::Error>> {
        let (ours, theirs) = (self.shard(), other.shard());
        let apart = ours.keys().within(theirs.keys()).is_empty();
        if !apart || ours.space() != theirs.space() {
            return Err(Unjoined::Astray);
        }
        if self.kv().is_locked() || other.kv().is_locked() {
            return Err(Unjoined::Locked);
        }
        for span in theirs.keys().iter() {
            let graph = set_apart(other.graph(), &span)?;
            self.join_span((other, &graph), &span)?;
        }
        self.inherit(other);
        Ok(())
    }

    /// Takes over what `other` holds of `span`, whose partitions `graph` has
    /// in graphs of their own.
    fn join_span(
        &mut self,
        (other, graph): (&Self, &Partitions),
        span: &Span,
    ) -> Result<(), Unjoined<M::Error>> {
        let given = other.holding(graph, span)?;
        let now = self.kv().now().max(other.kv().now());
        let deadline = now.after(WHILE);
        let primary = Primary::new(self.shard().space(), span.start().to_vec());
        let id = joining(&given);
        let open = Passage::new(id, primary.clone(), deadline, span.clone());
        self.taken(now, Command::Hand(Hand::Open(open)))?;
        for missing in given.missing(&self.holding(self.graph(), span)?) {
            let piece = match missing {
                Missing::Whole(piece) => Some(piece),
                Missing::Cut(cutting) => cutting
                    .read((other.kv(), graph))
                    .map_err(Unjoined::Medium)?,
            };
            if let Some(piece) = piece {
                self.taken(now, Command::Hand(Hand::Stage(id, piece)))?;
            }
        }
        // As this shard has it: the contents name its apps too, which an
        // install that has not reached both may have made differ.
        let contents = self.holding(self.graph(), span)?.contents();
        let nothing = Draft::new(Version::ZERO).into_part(primary.space());
        let part = nothing.handing(Handing::new(Way::Take, span.clone(), contents));
        let digest = part.digest().map_err(io::Error::other)?;
        let outline = Outline::of([digest]).ok_or(Unjoined::Astray)?;
        let prepare = Prepare::new(id, primary.clone(), deadline, outline, part);
        self.taken(now, Command::Prepare(prepare))?;
        let decide = Decide::new(id, primary, deadline, Decision::Committed(now));
        self.taken(now, Command::Decide(decide))
    }

    /// What it holds of `span`, or has of it on its way in, with its graph
    /// as `graph` has it.
    fn holding(&self, graph: &Partitions, span: &Span) -> Result<Manifest, Unjoined<M::Error>> {
        let held = Manifest::of((self.kv(), graph), span);
        held.map_err(Unjoined::Medium)??.ok_or(Unjoined::Astray)
    }

    /// Decides each part prepared here that `decided` knows the end of.
    fn told(&mut self, decided: impl Fn(&Prepare) -> Option<Decision>) -> Result<(), M::Error> {
        let decide = |prepared: &Prepare| {
            let (id, primary) = (prepared.id(), prepared.primary().clone());
            let decision = decided(prepared)?;
            Some(Decide::new(id, primary, prepared.deadline(), decision))
        };
        let commands: Vec<Decide> = self.kv().pending().filter_map(decide).collect();
        for command in commands {
            let moment = match command.decision() {
                Decision::Committed(at) => at,
                Decision::Commit(_) | Decision::Abort | _ => self.kv().now(),
            };
            let _decided = self.step(moment, Command::Decide(command))?;
        }
        Ok(())
    }

    /// Takes `step` at the moment `now`, which has to do something.
    fn taken(&mut self, now: Deadline, step: Command) -> Result<(), Unjoined<M::Error>> {
        match self.step(now, step).map_err(Unjoined::Medium)? {
            Applied::Data(Outcome::Aborted(abort)) => Err(Unjoined::Refused(Box::new(abort))),
            Applied::Data(_) => Ok(()),
            Applied::Split(_) | Applied::Misrouted(_) | Applied::Locked => Err(Unjoined::Astray),
        }
    }

    /// Applies `command` at the next version, at the moment `now`.
    fn step(&mut self, now: Deadline, command: Command) -> Result<Applied, M::Error> {
        let next = Version::new(self.kv().version().get().saturating_add(1));
        self.apply_noting(next, now, command, |_| {})
    }
}

/// `graph` with the partitions that go with `span` in graphs of their own,
/// each whole.
fn set_apart(graph: &Partitions, span: &Span) -> Result<Partitions, GraphError> {
    let mut graph = graph.clone();
    if let Some(vgps) = partitions(span) {
        graph.cut_out(&vgps)?;
    }
    while let Some(tract) = { graph.writing().next() } {
        let _writing = graph.write(tract.first(), u32::MAX)?;
    }
    Ok(graph)
}

/// The id of the handover that joins what `given` lists: no other shard ever
/// heard of it, and whoever joins the same makes the same.
fn joining(given: &Manifest) -> TxnId {
    let id = blake3::derive_key(JOINING, given.contents().as_bytes());
    let (id, _) = id.split_first_chunk().unwrap_or((&[0; 16], &[]));
    TxnId::new(u128::from_le_bytes(*id))
}
