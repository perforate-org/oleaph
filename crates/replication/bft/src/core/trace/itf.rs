//! The states of `specs/bft/bft.qnt`, read from a trace in the Informal
//! Trace Format (ITF) with `oleaph_itf`.

use oleaph_itf::{Error, Result, Step, Term, Trace};

use super::{Block, Name, Picks, Proposal, Qc, Replica, State, Tc, Timeout, Vote};

impl State {
    /// Reads every state of `trace`.
    pub(super) fn all(trace: &Trace) -> Result<Vec<Self>> {
        trace.steps().map(Self::read).collect()
    }

    fn read(step: Step<'_>) -> Result<Self> {
        Ok(Self {
            replicas: pairs(step.var("replicas")?, text, Replica::read)?,
            blocks: pairs(step.var("blocks")?, nat, Block::read)?,
            proposals: each(step.var("proposals")?, Proposal::read)?,
            votes: each(step.var("votes")?, Vote::read)?,
            timeouts: each(step.var("timeouts")?, Timeout::read)?,
            action: step.action()?.to_owned(),
            picks: Picks::read(step)?,
        })
    }

    /// The replica the action stood for.
    pub(super) fn replica(&self) -> Name {
        self.picked(self.picks.replica.clone(), "r")
    }

    pub(super) fn proposal(&self) -> Proposal {
        self.picked(self.picks.proposal, "p")
    }

    pub(super) fn qc(&self) -> Qc {
        self.picked(self.picks.qc, "q")
    }

    pub(super) fn tc(&self) -> Tc {
        self.picked(self.picks.tc, "tc")
    }

    fn picked<T>(&self, pick: Option<T>, name: &str) -> T {
        pick.unwrap_or_else(|| panic!("{} picked no {name}", self.action))
    }
}

impl Picks {
    fn read(step: Step<'_>) -> Result<Self> {
        let pick = |name| step.pick(name).ok();
        Ok(Self {
            replica: pick("r").map(text).transpose()?,
            proposal: pick("p").map(Proposal::read).transpose()?,
            qc: pick("q").map(Qc::read).transpose()?,
            tc: pick("tc").map(Tc::read).transpose()?,
        })
    }
}

impl Qc {
    fn read(qc: Term<'_>) -> Result<Self> {
        Ok(Self {
            view: qc.field("view")?.nat()?,
            block: qc.field("block")?.nat()?,
        })
    }
}

impl Tc {
    fn read(tc: Term<'_>) -> Result<Self> {
        Ok(Self {
            view: tc.field("view")?.nat()?,
            high: Qc::read(tc.field("high")?)?,
        })
    }

    fn maybe(maybe: Term<'_>) -> Result<Option<Self>> {
        match maybe.variant()? {
            ("Entered", tc) => Self::read(tc).map(Some),
            ("NoTC", _) => Ok(None),
            (other, _) => Err(Error::UnknownTag(other.to_owned())),
        }
    }
}

impl Replica {
    fn read(replica: Term<'_>) -> Result<Self> {
        Ok(Self {
            view: replica.field("view")?.nat()?,
            voted: replica.field("voted")?.nat()?,
            lock: Qc::read(replica.field("lock")?)?,
            proposed: replica.field("proposed")?.nat()?,
            entered: Tc::maybe(replica.field("entered")?)?,
            decided: each(replica.field("decided")?, nat)?,
            clock: replica.field("clock")?.nat()?,
        })
    }
}

impl Block {
    fn read(block: Term<'_>) -> Result<Self> {
        Ok(Self {
            view: block.field("view")?.nat()?,
            parent: block.field("parent")?.nat()?,
            justify: block.field("justify")?.nat()?,
            proposer: text(block.field("proposer")?)?,
            time: block.field("time")?.nat()?,
        })
    }
}

impl Proposal {
    fn read(proposal: Term<'_>) -> Result<Self> {
        Ok(Self {
            block: proposal.field("block")?.nat()?,
            timeout: Tc::maybe(proposal.field("timeout")?)?,
        })
    }
}

impl Vote {
    fn read(vote: Term<'_>) -> Result<Self> {
        Ok(Self {
            voter: text(vote.field("voter")?)?,
            view: vote.field("view")?.nat()?,
            block: vote.field("block")?.nat()?,
        })
    }
}

impl Timeout {
    fn read(timeout: Term<'_>) -> Result<Self> {
        Ok(Self {
            voter: text(timeout.field("voter")?)?,
            view: timeout.field("view")?.nat()?,
            high: Qc::read(timeout.field("high")?)?,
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
