//! Trace validation: replays runs of the Quint model `specs/dag/dag.qnt`
//! against [`Dag`], to find where the model and the code part.
//!
//! A trace, in the Informal Trace Format, holds every state of one run of
//! the model and, for each step, the action taken and the member it stood
//! for. After every step the replay checks, of each correct member:
//!
//! - that a [`Dag`] takes in every block the member holds, each from the
//!   blocks of the rounds before it;
//! - when the member has just taken in all it may, that the `Dag` refuses
//!   every block made that the member did not take in;
//! - when the member has just proposed, that its block is the one the
//!   `Dag` of the blocks it held makes: the same references and claims,
//!   with commands if it held one and its blocks may carry more;
//! - when the member has just committed, that what the `Dag` decides is
//!   what the model gave out.
//!
//! The members are those of the trace, with the faults [`Tolerance::of`]
//! allows that many, and one leader a round, in turn: the instances
//! `n4f0`, `n4f1` and `n7f2`, and `n4f1w`, where two blocks with
//! commands of one author may wait, which the code reads off the name
//! of a trace. The traces are
//! `specs/dag/traces/*.itf.json`, or those in the directory
//! `OLEAPH_DAG_TRACES` names. `specs/dag/check.sh replay` makes new ones.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use oleaph_consensus::{NodeId, Tolerance};
use oleaph_itf::{Error, Result, Step, Term, Trace};

use super::tests::{BARE, cited, id};
use super::{
    BlockId, Claim, Dag, Decider, Decision, Depth, Header, Ledger, Proposer, Quota, Rota, Round,
    Turns,
};
use crate::fixture::DOMAIN;
use crate::view::Rank;

/// `Block`: the name of a block in the model.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Name {
    round: u64,
    author: u64,
    version: u8,
}

impl Name {
    fn read(block: Term<'_>) -> Result<Self> {
        Ok(Self {
            round: block.field("round")?.nat()?,
            author: member(block.field("author")?)?,
            version: small(block.field("version")?)?,
        })
    }

    fn id(self) -> BlockId {
        id(self.author, self.round, self.version)
    }
}

/// One state of a trace, with the action that led to it and the member
/// the action stood for.
struct State {
    /// Every block made, in the order of the rounds.
    blocks: BTreeMap<Name, Header>,
    /// What each correct member holds.
    seen: BTreeMap<u64, BTreeSet<Name>>,
    /// The round of the last leader block each correct member
    /// committed.
    committed: BTreeMap<u64, u64>,
    /// The correct members that hold a command none of their blocks
    /// carries.
    pending: BTreeSet<u64>,
    /// The decisions the members gave out, each with the sub-DAGs it
    /// commits, without the first blocks of round 0.
    outputs: Vec<(Vec<Decision>, Vec<BTreeSet<BlockId>>)>,
    action: String,
    member: Option<u64>,
    /// Which block of an author that made two the action refers to.
    pick: Option<u64>,
}

impl State {
    fn read(step: Step<'_>) -> Result<Self> {
        Ok(Self {
            blocks: step
                .var("blocks")?
                .map()?
                .map(|(block, content)| {
                    let name = Name::read(block)?;
                    Ok((name, header(name, content)?))
                })
                .collect::<Result<_>>()?,
            seen: step
                .var("replicas")?
                .map()?
                .map(|(name, replica)| Ok((member(name)?, names(replica.field("seen")?)?)))
                .collect::<Result<_>>()?,
            committed: step
                .var("replicas")?
                .map()?
                .map(|(name, replica)| Ok((member(name)?, replica.field("committed")?.nat()?)))
                .collect::<Result<_>>()?,
            pending: step
                .var("replicas")?
                .map()?
                .map(|(name, replica)| Ok((member(name)?, replica.field("pending")?.boolean()?)))
                .collect::<Result<Vec<_>>>()?
                .into_iter()
                .filter_map(|(member, pending)| pending.then_some(member))
                .collect(),
            outputs: step
                .var("outputs")?
                .set()?
                .map(|output| {
                    let decided = output
                        .field("decided")?
                        .list()?
                        .map(decision)
                        .collect::<Result<_>>()?;
                    let subdags = output
                        .field("subdags")?
                        .list()?
                        .map(made)
                        .collect::<Result<_>>()?;
                    Ok((decided, subdags))
                })
                .collect::<Result<_>>()?,
            action: step.action()?.to_owned(),
            member: step.pick("v").ok().map(member).transpose()?,
            pick: step.pick("pick").ok().map(Term::nat).transpose()?,
        })
    }
}

/// The member the model names `n1`, `n2` and so on: member 1, 2 and so on.
fn member(name: Term<'_>) -> Result<u64> {
    let name = name.text()?;
    name.strip_prefix('n')
        .and_then(|number| number.parse().ok())
        .ok_or_else(|| Error::UnknownTag(name.to_owned()))
}

fn names(set: Term<'_>) -> Result<BTreeSet<Name>> {
    set.set()?.map(Name::read).collect()
}

/// The blocks of `set` that a member made: those of round 0 are given.
fn made(set: Term<'_>) -> Result<BTreeSet<BlockId>> {
    Ok(names(set)?
        .into_iter()
        .filter(|name| name.round != 0)
        .map(Name::id)
        .collect())
}

/// A number that fits a byte: a block's version, or a rank.
fn small(number: Term<'_>) -> Result<u8> {
    let number = number.nat()?;
    u8::try_from(number).map_err(|_| Error::UnknownTag(number.to_string()))
}

fn rank(rank: Term<'_>) -> Result<Rank> {
    let rank = small(rank)?;
    Rank::new(rank).ok_or_else(|| Error::UnknownTag(rank.to_string()))
}

fn header(name: Name, content: Term<'_>) -> Result<Header> {
    let mut claims = Vec::new();
    for (slot, claim) in content.field("claims")?.map()? {
        let claim = match claim.variant()? {
            ("NoClaim", _) => continue,
            ("CertCommit", block) => Claim::Commit(Name::read(block)?.id()),
            ("CertSkip", _) => Claim::Skip,
            (other, _) => return Err(Error::UnknownTag(other.to_owned())),
        };
        claims.push((rank(slot)?, claim));
    }
    let refs = names(content.field("refs")?)?;
    let bare = Header::new(
        NodeId::new(name.author),
        Round::new(name.round),
        refs.into_iter().map(|to| cited(to.id())),
        claims,
    );
    // The model counts the blocks with commands, not their bytes.
    Ok(if content.field("load")?.boolean()? {
        bare.carrying(LOAD)
    } else {
        bare
    })
}

/// The bytes of the commands of a block that carries some.
const LOAD: u32 = 1;

fn decision(decision: Term<'_>) -> Result<Decision> {
    match decision.variant()? {
        ("Commit", block) => Ok(Decision::Commit(Name::read(block)?.id())),
        ("Skip", _) => Ok(Decision::Skip),
        (other, _) => Err(Error::UnknownTag(other.to_owned())),
    }
}

/// The committee of a trace, and the trace's place in the report of a
/// failure.
struct Replay {
    trace: String,
    genesis: Vec<(BlockId, NodeId)>,
    rota: Rota,
    turns: Turns,
    tolerance: Tolerance,
    /// How many blocks with commands of one author may wait (`Window`).
    quota: Quota,
    /// How far under a block its floor is (`Depth`).
    depth: Depth,
    /// The last round the model has slots of.
    last: Round,
}

impl Replay {
    fn new(trace: String, states: &[State]) -> Self {
        let first = states.first().unwrap();
        let members: Vec<u64> = first.blocks.keys().map(|name| name.author).collect();
        let last = states.last().unwrap().blocks.keys().next_back().unwrap();
        let window = if trace.starts_with("n4f1w") { 2 } else { 16 };
        let depth = if trace.starts_with("n4f0g") { 3 } else { 64 };
        Self {
            quota: Quota::new(window, u64::MAX),
            depth: Depth::new(depth),
            trace,
            genesis: first
                .blocks
                .keys()
                .map(|name| (name.id(), NodeId::new(name.author)))
                .collect(),
            rota: Rota::new(members.iter().copied().map(NodeId::new), Rank::TOP),
            turns: Turns::new(members.iter().copied().map(NodeId::new), DOMAIN),
            tolerance: Tolerance::of(members.len()).unwrap(),
            last: Round::new(last.round),
        }
    }

    /// The DAG of the blocks `member` holds in `state`, which it must
    /// take in: one whose holder committed the leader blocks the member
    /// did.
    fn dag(&self, state: &State, member: u64, at: &str) -> Dag {
        let mut dag = Dag::founded(self.genesis.iter().copied())
            .within(self.quota)
            .reaching(self.depth);
        dag.commit(Round::new(state.committed[&member]));
        for name in &state.seen[&member] {
            let header = state.blocks[name].clone();
            if let Err(refusal) = dag.insert(name.id(), header, &self.rota, self.tolerance) {
                panic!("{at}: {name:?}, which the model's member holds, is refused: {refusal:?}");
            }
        }
        dag
    }

    fn replay(&self, states: &[State]) {
        let mut before: Option<&State> = None;
        for (number, state) in states.iter().enumerate() {
            let at = format!("{} state {number} ({})", self.trace, state.action);
            for member in state.seen.keys() {
                let _taken = self.dag(state, *member, &at);
            }
            self.acted(state, before, &at);
            before = Some(state);
        }
    }

    /// The correct member of `state`'s action, if it is one's, did what
    /// the code does: `before` is the state it acted in.
    fn acted(&self, state: &State, before: Option<&State>, at: &str) {
        let Some(member) = state
            .member
            .filter(|member| state.seen.contains_key(member))
        else {
            return;
        };
        let dag = self.dag(state, member, at);
        match state.action.as_str() {
            "take" => self.took_all(state, &dag, at),
            "propose" => self.claimed(state, before.unwrap(), at),
            "rejoin" => self.rejoined(state, before.unwrap(), at),
            "commit" => self.committed(state, &dag, at),
            _ => {}
        }
    }

    /// What the code decides from `dag` is what the model gave out, and
    /// so are the sub-DAGs those decisions commit.
    fn committed(&self, state: &State, dag: &Dag, at: &str) {
        let slots = Decider::new(dag, &self.rota, self.tolerance).decided(self.last);
        let decided: Vec<Decision> = slots.iter().map(|(_, decision)| *decision).collect();
        let subdags: Vec<BTreeSet<BlockId>> = Ledger::new(self.turns.clone(), self.tolerance)
            .commit(dag, &BARE, &slots)
            .iter()
            .map(|subdag| subdag.blocks().iter().copied().collect())
            .collect();
        assert!(
            state.outputs.contains(&(decided.clone(), subdags.clone())),
            "{at}: the code decides {decided:?} and commits {subdags:?}, which the model gave not out: {:?}",
            state.outputs
        );
    }

    /// A member that took in all it may holds `dag`: the code takes in
    /// none of the other blocks made.
    fn took_all(&self, state: &State, dag: &Dag, at: &str) {
        for (name, header) in &state.blocks {
            if dag.get(name.id()).is_some() {
                continue;
            }
            let taken = dag
                .clone()
                .insert(name.id(), header.clone(), &self.rota, self.tolerance);
            assert!(
                taken.is_err(),
                "{at}: {name:?}, which the model's member does not take in, is taken in"
            );
        }
    }

    /// The block the member of the action made in the state `before` is
    /// the one the code makes of the blocks it held: with commands if it
    /// held one and its blocks may carry more.
    fn claimed(&self, state: &State, before: &State, at: &str) {
        let member = state.member.unwrap();
        let given = before.pending.contains(&member);
        let (name, header) = state
            .blocks
            .iter()
            .rfind(|(name, _)| name.author == member && name.version == 0)
            .unwrap();
        let own = Name {
            round: name.round.saturating_sub(1),
            ..*name
        };
        let first = state.pick == Some(0);
        let dag = self.dag(before, member, at);
        let proposed = Proposer::new(&dag, &self.rota, self.tolerance).after(own.id(), |ids| {
            if first { ids.first() } else { ids.last() }.copied()
        });
        let proposed = proposed.map(|bare| {
            if given && dag.room(&bare) > 0 {
                bare.carrying(LOAD)
            } else {
                bare
            }
        });
        assert_eq!(
            proposed.as_ref(),
            Some(header),
            "{at}: {name:?} is not the block the code makes"
        );
    }

    /// The block the member of the action started again with in the
    /// state `before` is the one the code makes of the blocks it held,
    /// abreast of the others: it carries no commands.
    fn rejoined(&self, state: &State, before: &State, at: &str) {
        let member = state.member.unwrap();
        let last = |of: &State| {
            let own = |(name, _): &(&Name, &Header)| name.author == member && name.version == 0;
            of.blocks.iter().rfind(own).map(|(name, _)| *name).unwrap()
        };
        let (own, name) = (last(before), last(state));
        let first = state.pick == Some(0);
        let dag = self.dag(before, member, at);
        let proposed = Proposer::new(&dag, &self.rota, self.tolerance).abreast(own.id(), |ids| {
            if first { ids.first() } else { ids.last() }.copied()
        });
        assert_eq!(dag.room(&state.blocks[&name]), 0, "{at}: {name:?} has room");
        assert_eq!(
            proposed.as_ref(),
            Some(&state.blocks[&name]),
            "{at}: {name:?} is not the block the code starts again with"
        );
    }
}

#[test]
fn the_code_follows_the_model() {
    let fixed = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../specs/dag/traces");
    let paths = oleaph_itf::traces("OLEAPH_DAG_TRACES", &fixed).unwrap();
    assert!(!paths.is_empty(), "no traces to replay");
    for path in paths {
        let trace = Trace::read(&path).unwrap();
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        let states: Vec<State> = trace
            .steps()
            .map(State::read)
            .collect::<Result<_>>()
            .unwrap();
        Replay::new(name, &states).replay(&states);
    }
}
