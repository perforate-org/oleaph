//! The states of `specs/rounds/rounds.qnt`, read from a trace in the
//! Informal Trace Format (ITF) with `oleaph_itf`.

use oleaph_itf::{Error, Result, Step, Term, Trace};

use super::{Block, Name, Picks, Replica, Share, State};

impl State {
    /// Reads every state of `trace`.
    pub(super) fn all(trace: &Trace) -> Result<Vec<Self>> {
        trace.steps().map(Self::read).collect()
    }

    fn read(step: Step<'_>) -> Result<Self> {
        Ok(Self {
            replicas: pairs(step.var("replicas")?, text, Replica::read)?,
            blocks: pairs(step.var("blocks")?, nat, Block::read)?,
            notes: each(step.var("notes")?, Share::read)?,
            finals: each(step.var("finals")?, Share::read)?,
            action: step.action()?.to_owned(),
            picks: Picks::read(step)?,
        })
    }

    /// The replica the action stood for.
    pub(super) fn replica(&self) -> Name {
        self.picks
            .replica
            .clone()
            .unwrap_or_else(|| panic!("{} picked no replica", self.action))
    }

    /// The block the action took.
    pub(super) fn block(&self) -> u64 {
        self.picks
            .block
            .unwrap_or_else(|| panic!("{} picked no block", self.action))
    }
}

impl Picks {
    fn read(step: Step<'_>) -> Result<Self> {
        let pick = |name| step.pick(name).ok();
        Ok(Self {
            replica: pick("r").map(text).transpose()?,
            block: pick("b").map(nat).transpose()?,
        })
    }
}

impl Replica {
    fn read(replica: Term<'_>) -> Result<Self> {
        let entered = match replica.field("entered")?.variant()? {
            ("Known", block) => Some(block.nat()?),
            ("Forgotten", _) => None,
            (other, _) => return Err(Error::UnknownTag(other.to_owned())),
        };
        Ok(Self {
            round: replica.field("round")?.nat()?,
            turn: replica.field("turn")?.nat()?,
            entered,
            noted: each(replica.field("noted")?, nat)?,
            proposed: each(replica.field("proposed")?, nat)?,
            seen: each(replica.field("seen")?, nat)?,
            decided: each(replica.field("decided")?, nat)?,
        })
    }
}

impl Block {
    fn read(block: Term<'_>) -> Result<Self> {
        Ok(Self {
            round: block.field("round")?.nat()?,
            rank: block.field("rank")?.nat()?,
            proposer: text(block.field("proposer")?)?,
            parent: block.field("parent")?.nat()?,
        })
    }
}

impl Share {
    fn read(share: Term<'_>) -> Result<Self> {
        Ok(Self {
            signer: text(share.field("signer")?)?,
            block: share.field("block")?.nat()?,
        })
    }
}

fn nat(term: Term<'_>) -> Result<u64> {
    term.nat()
}

fn text(term: Term<'_>) -> Result<String> {
    term.text().map(str::to_owned)
}

/// The elements of the set `set`, each read by `read`.
fn each<T, C: FromIterator<T>>(set: Term<'_>, read: impl Fn(Term<'_>) -> Result<T>) -> Result<C> {
    set.set()?.map(read).collect()
}

/// The entries of the map `map`, each key read by `key` and each value by
/// `value`.
fn pairs<K, V, C: FromIterator<(K, V)>>(
    map: Term<'_>,
    key: impl Fn(Term<'_>) -> Result<K>,
    value: impl Fn(Term<'_>) -> Result<V>,
) -> Result<C> {
    map.map()?.map(|(k, v)| Ok((key(k)?, value(v)?))).collect()
}
