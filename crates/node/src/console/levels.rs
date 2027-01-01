//! What the console tells of levels, and has the meta shard decide on them: see
//! [`crate::chores::levels`]. It tells which nodes may stop now too, as whoever
//! brings the nodes to another release does so one after the other.

use oleaph_consensus::Replicated as _;
use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, SystemTime};

use oleaph_levels::Step;
use oleaph_meta::{Heading, Known, Lacking, Meta, Pace, Ready, Registry, Reported};
use oleaph_net::{Quic, Store};
use oleaph_raft::NodeId;
use oleaph_shard::ShardId;

use crate::chores::balance::fare::{Fare, Witness};
use crate::chores::balance::homes::asked;
use crate::chores::balance::quorums::Quorums;
use crate::chores::levels::members;
use crate::client::watch::rounded;

/// What an operator does with the level.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Turn {
    /// Shows it.
    Show,
    /// Tries the next one now.
    Raise,
    /// Goes back to the one before.
    Lower,
    /// Keeps for good the one that is tried.
    Settle,
    /// Has it stay until told otherwise.
    Hold,
    /// Lets it go up by itself again.
    Resume,
}

impl Turn {
    /// Reads the words after `level`.
    pub(super) fn parse(words: &[&str]) -> Option<Self> {
        Some(match words {
            [] => Self::Show,
            ["raise"] => Self::Raise,
            ["lower"] => Self::Lower,
            ["settle"] => Self::Settle,
            ["hold"] => Self::Hold,
            ["resume"] => Self::Resume,
            _ => return None,
        })
    }

    /// Does it, and shows what came of it.
    pub(super) async fn run(self, with: (&Store, &Quic, &Witness)) -> String {
        let shown = done(with, self).await;
        shown.unwrap_or_else(|error| format!("error: {error}"))
    }

    /// What the meta shard is to record after `last`, where `ready` says what the
    /// next level lacks, or why it is not to.
    fn next(self, last: Heading, ready: Result<Ready, Lacking>) -> Result<Heading, String> {
        let now = last.course();
        let tries_none = || format!("{now} is settled already");
        let paced = |pace| {
            let other = (last.pace() != pace).then(|| last.at(pace));
            other.ok_or_else(|| "it does already".to_owned())
        };
        match self {
            Self::Show => Ok(last),
            Self::Raise => match ready {
                Ok(ready) => Ok(ready.raised()),
                Err(lacking) => Err(lacks(last, &lacking)),
            },
            Self::Lower => last.then(Step::Lower).ok_or_else(tries_none),
            Self::Settle => last.then(Step::Settle).ok_or_else(tries_none),
            Self::Hold => paced(Pace::Held),
            Self::Resume => paced(Pace::ByItself),
        }
    }
}

/// Does `turn`, and shows what came of it.
async fn done(
    (store, ask, witness): (&Store, &Quic, &Witness),
    turn: Turn,
) -> Result<String, String> {
    let meta = super::meta(store).await.ok_or(NO_META)?;
    let calls = Meta::new(&meta, ask);
    let registry = calls.registry().await.map_err(|error| error.to_string())?;
    let last = registry.heading().ok_or(NO_COURSE)?;
    // What this node's replica knows: what it is behind by is only later.
    let ready = registry.ready(&members(&meta), meta.course());
    if turn == Turn::Show {
        let fares = fares(&meta, ask, witness).await;
        return Ok(shown(&registry, (last, ready), &fares));
    }
    let next = turn.next(last, ready)?;
    match calls.head(next).await {
        Ok(Reported::Recorded) => Ok(format!("ok: {}", headed(next))),
        Ok(Reported::Stale | _) => Err("another changed it meanwhile: try again".to_owned()),
        Err(error) => Err(error.to_string()),
    }
}

/// What a node without a replica of the meta shard says.
const NO_META: &str = "this node holds no replica of the meta shard";

/// What the meta shard tells before its leader recorded the first course.
const NO_COURSE: &str = "the meta shard did not say yet: try again in a moment";

/// How each node of `meta`'s shard says it fares: `None` for one that does not
/// answer.
async fn fares(
    meta: &oleaph_net::Replica,
    ask: &Quic,
    witness: &Witness,
) -> BTreeMap<NodeId, Option<Fare>> {
    let members = meta.members();
    let peers = members.peers().map(|(node, peer)| (node, peer.clone()));
    let mut peers: BTreeMap<_, _> = peers.collect();
    let mut fares: BTreeMap<_, _> = peers.keys().map(|node| (*node, None)).collect();
    let _own = peers.remove(&meta.id());
    fares.extend(asked(ask, &peers).await);
    let _unasked = fares.insert(meta.id(), Some(witness.look()));
    fares
}

/// The level, what comes next, and a line for each node.
fn shown(
    registry: &Registry,
    (last, ready): (Heading, Result<Ready, Lacking>),
    fares: &BTreeMap<NodeId, Option<Fare>>,
) -> String {
    let told = fares
        .iter()
        .filter_map(|(node, fare)| Some((*node, fare.as_ref()?)));
    let quorums = Quorums::of(told);
    let next = match ready {
        Ok(ready) => goes(last, ready.rest(SystemTime::now())),
        Err(lacking) => lacks(last, &lacking),
    };
    let mut lines = vec![headed(last), next];
    for (node, fare) in fares {
        let known = registry.known(*node);
        let fare = fare.as_ref().map(|fare| Standing {
            waiting: quorums.without(*node),
            before: fare.before(last.course().turn()),
        });
        lines.push(line(*node, known, fare));
    }
    lines.join("\n")
}

/// What a node that answers stands for.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Standing {
    /// The shards that would wait if it stopped.
    waiting: BTreeSet<ShardId>,
    /// Those that its disk holds from before the last course.
    before: BTreeSet<ShardId>,
}

/// What `node`, which told that it is `known`, may do now.
fn line(node: NodeId, known: Option<&Known>, standing: Option<Standing>) -> String {
    let release = known.map_or_else(
        || "did not tell its release".to_owned(),
        |known| format!("knows {}", known.release().newest()),
    );
    let Some(standing) = standing else {
        return format!("{node} {release}, does not answer");
    };
    let may = if standing.waiting.is_empty() {
        "may stop now".to_owned()
    } else {
        format!(
            "may not stop: {} would wait",
            super::nodes::list(&standing.waiting)
        )
    };
    let before = if standing.before.is_empty() {
        String::new()
    } else {
        let before = super::nodes::list(&standing.before);
        format!(", not written to its disk at this level yet: {before}")
    };
    format!("{node} {release}, {may}{before}")
}

/// The level of `heading`, and whether it stays.
fn headed(heading: Heading) -> String {
    let held = match heading.pace() {
        Pace::Held => ", held",
        Pace::ByItself | _ => "",
    };
    format!("{}{held}", heading.course())
}

/// What comes after `last` where every node knows it: the cluster goes there by
/// itself after `rest`, if it does.
fn goes(last: Heading, rest: Option<Duration>) -> String {
    let next = last.course().level().next();
    match rest {
        None => format!("every node knows {next}: `level raise` tries it"),
        Some(rest) if rest.is_zero() => format!("{next} is next, in a moment"),
        Some(rest) => format!(
            "{next} is next, in {}: `level raise` tries it now, `level hold` keeps it from that",
            rounded(rest)
        ),
    }
}

/// What the next level lacks after `last`.
fn lacks(last: Heading, lacking: &Lacking) -> String {
    let next = last.course().level().next();
    match lacking {
        Lacking::Course => NO_COURSE.to_owned(),
        Lacking::Settling => "`level settle` keeps it for good, `level lower` goes back".to_owned(),
        Lacking::Nodes(nodes) => {
            let nodes: Vec<String> = nodes.iter().map(NodeId::to_string).collect();
            format!("{next} waits until these know it: {}", nodes.join(", "))
        }
        Lacking::Shards(shards) => {
            let shards = super::nodes::list(shards);
            format!("{next} waits until these took the last change: {shards}")
        }
        _ => format!("{next} waits"),
    }
}

#[cfg(test)]
mod tests {
    use oleaph_levels::{Course, Release};

    use super::*;

    const FIRST: Course = Course::first(Release::OURS);

    fn settled() -> Heading {
        Heading::new(FIRST)
    }

    fn lacking() -> Result<Ready, Lacking> {
        Err(Lacking::Nodes([NodeId::new(2), NodeId::new(3)].into()))
    }

    #[test]
    fn an_operator_steers_the_level() {
        let tried = settled().then(Step::Raise).unwrap();
        let back = tried.then(Step::Lower).unwrap();
        for (turn, last, next) in [
            (Turn::Lower, tried, Ok(back)),
            (Turn::Settle, tried, Ok(tried.then(Step::Settle).unwrap())),
            (Turn::Lower, settled(), Err("level 1 is settled already")),
            (Turn::Settle, settled(), Err("level 1 is settled already")),
            (Turn::Hold, settled(), Ok(settled().at(Pace::Held))),
            (Turn::Resume, back, Ok(back.at(Pace::ByItself))),
            (Turn::Hold, back, Err("it does already")),
            (Turn::Resume, settled(), Err("it does already")),
            (
                Turn::Raise,
                settled(),
                Err("level 2 waits until these know it: n2, n3"),
            ),
        ] {
            let next = next.map_err(str::to_owned);
            assert_eq!(turn.next(last, lacking()), next, "{turn:?} {last:?}");
        }
    }

    #[test]
    fn a_heading_says_what_is_next() {
        let tried = settled().then(Step::Raise).unwrap();
        assert_eq!(headed(settled()), "level 1");
        assert_eq!(headed(tried), "level 2, not settled");
        assert_eq!(headed(tried.then(Step::Lower).unwrap()), "level 1, held");
        let said = |lacking| lacks(settled(), &lacking);
        assert!(said(Lacking::Settling).starts_with("`level settle` keeps"));
        assert!(said(Lacking::Shards([ShardId::new(4)].into())).ends_with("change: s4"));
        assert_eq!(said(Lacking::Course), NO_COURSE);
    }

    #[test]
    fn a_cluster_says_when_it_goes_on() {
        let said = |rest| goes(settled(), rest);
        assert_eq!(
            said(None),
            "every node knows level 2: `level raise` tries it"
        );
        assert_eq!(said(Some(Duration::ZERO)), "level 2 is next, in a moment");
        let waits = said(Some(Duration::from_mins(3)));
        assert!(waits.starts_with("level 2 is next, in 3 min: "), "{waits}");
    }

    #[test]
    fn a_node_says_what_it_may_do() {
        let node = NodeId::new(2);
        let known = Known::new(node, Release::OURS, SystemTime::UNIX_EPOCH);
        let shards: BTreeSet<_> = [ShardId::new(1), ShardId::new(4)].into();
        let free = Standing::default();
        let needed = Standing {
            waiting: shards.clone(),
            ..Standing::default()
        };
        let behind = Standing {
            before: shards,
            ..Standing::default()
        };
        for (standing, said) in [
            (None, "n2 knows level 1, does not answer"),
            (Some(free), "n2 knows level 1, may stop now"),
            (
                Some(needed),
                "n2 knows level 1, may not stop: s1, s4 would wait",
            ),
            (
                Some(behind),
                "n2 knows level 1, may stop now, not written to its disk at this level yet: s1, s4",
            ),
        ] {
            assert_eq!(line(node, Some(&known), standing), said);
        }
        let untold = line(node, None, None);
        assert_eq!(untold, "n2 did not tell its release, does not answer");
    }
}
