//! How a command on a sorted set runs. Its members are counted under the
//! set's head ([`oleaph_storage::Scores`]): a write runs as a script that
//! keeps the count and the keys in score order, and refuses a key that
//! holds another kind; a read of scores reads the key's kinds and the
//! members at one version; a read by rank or score runs alone, as one
//! [`Ranking`](oleaph_client::Ranking).

use oleaph_client::{Ranked as Found, Standing};
use oleaph_storage::{Answer as Said, Mark, Op, Score};

use super::{Alone, How, KINDS, Shape, refusing, unexpected};
use crate::command::{Many, Order, Reading, Shown, Sorted, Tally};
use crate::part::{self, Kind};
use crate::refusal::Refusal;
use crate::reply::Reply;

/// What a read of a sorted set's members replies, from the values of its
/// kinds and then of the members.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::connection) enum Scored {
    /// The member's score: `ZSCORE`.
    One,
    /// Each member's score: `ZMSCORE`.
    Many,
    /// How many members the set holds, as its head counts them: `ZCARD`.
    Count,
}

impl Scored {
    /// What it replies, having read the key's kinds and then the members.
    pub(super) fn reply(self, values: Vec<Option<Vec<u8>>>) -> Result<Reply, Refusal> {
        let mut values = values.into_iter();
        let kinds: Vec<_> = values.by_ref().take(KINDS).collect();
        if Kind::held(&kinds).is_some_and(|kind| kind != Kind::Sorted) {
            return Err(Refusal::WrongType);
        }
        let head = Kind::Sorted.of(kinds);
        // Members left behind by a set that is gone read as nothing.
        let scores = values.map(|value| {
            let score = head.as_ref().and(value);
            score.as_deref().and_then(Score::decode).map(score_reply)
        });
        Ok(match self {
            Self::One => scores.flatten().next().unwrap_or(Reply::Nil),
            Self::Many => Reply::Array(scores.map(|score| score.unwrap_or(Reply::Nil)).collect()),
            Self::Count => Reply::Integer(
                head.as_deref()
                    .and_then(oleaph_storage::integer)
                    .unwrap_or(0),
            ),
        })
    }
}

/// What a write to a sorted set replies, from what its operations
/// answered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::connection) enum Ranked {
    /// How many members it added, or added and gave new scores: `ZADD`.
    Tally(Tally),
    /// The new score, or nil: `ZINCRBY`, `ZADD INCR`.
    Score,
    /// How many members it removed: `ZREM`.
    Removed,
}

impl Ranked {
    /// What it replies, its operations having answered `answers`.
    pub(super) fn reply(self, answers: &[Said]) -> Result<Reply, Refusal> {
        let counted = |counts: fn(i64) -> bool| {
            Reply::count(
                answers
                    .iter()
                    .filter(|answer| matches!(answer, Said::Integer(said) if counts(*said)))
                    .count(),
            )
        };
        Ok(match self {
            // A put answers 1 when it added the member, 2 when it changed
            // its score; a removal 1 when it removed it.
            Self::Tally(Tally::Added) | Self::Removed => counted(|said| said == 1),
            Self::Tally(Tally::Changed) => counted(|said| said == 1 || said == 2),
            Self::Score => match answers.first() {
                Some(Said::Value(None)) => Reply::Nil,
                Some(Said::Value(Some(score))) => {
                    Score::decode(score).map_or(Reply::Nil, score_reply)
                }
                other => return Err(unexpected(other)),
            },
        })
    }
}

/// A score as Redis replies one: the shortest decimal that reads back as
/// it, in exponent form when very large or small; `inf` and `-inf`.
pub(in crate::connection) fn score_reply(score: Score) -> Reply {
    let number = score.get();
    let magnitude = number.abs();
    let text = if magnitude.is_infinite() || magnitude == 0.0 || (1e-5..1e17).contains(&magnitude) {
        number.to_string()
    } else {
        // Rust writes 1e21; Redis 1e+21.
        let written = format!("{number:e}");
        if written.contains("e-") {
            written
        } else {
            written.replace('e', "e+")
        }
    };
    Reply::text(&text)
}

/// What a read by rank or score replies of what it `found`.
pub(in crate::connection) fn reply_found(found: Found, reading: Reading) -> Result<Reply, Refusal> {
    Ok(match (found, reading) {
        (Found::Refused(_), _) => return Err(Refusal::WrongType),
        (Found::Window(members), Reading::Window(shown)) => Reply::Array(
            members
                .into_iter()
                .flat_map(|(name, score)| {
                    let score = match shown {
                        Shown::Names => None,
                        Shown::Scores => Some(score_reply(score)),
                    };
                    [Some(Reply::Bulk(name)), score].into_iter().flatten()
                })
                .collect(),
        ),
        (Found::Count(count), Reading::Count) => {
            Reply::Integer(i64::try_from(count).unwrap_or(i64::MAX))
        }
        (Found::Rank(None), Reading::Rank(_, Shown::Names)) => Reply::Nil,
        (Found::Rank(None), Reading::Rank(..)) => Reply::NilArray,
        (Found::Rank(Some(standing)), Reading::Rank(order, shown)) => {
            let rank = Reply::Integer(i64::try_from(ranked(standing, order)).unwrap_or(i64::MAX));
            match shown {
                Shown::Names => rank,
                Shown::Scores => Reply::Array(vec![rank, score_reply(standing.score())]),
            }
        }
        _ => return Err(unexpected(None)),
    })
}

/// The rank of the member that stands as `standing`, counted in `order`.
const fn ranked(standing: Standing, order: Order) -> u64 {
    match order {
        Order::Falling => standing.rank_falling(),
        Order::Rising | _ => standing.rank(),
    }
}

/// How `command` runs, or the read by rank or score, which runs alone.
pub(super) fn plan(command: Sorted) -> Result<(How, Shape), Alone> {
    Ok(match command {
        Sorted::Add {
            key,
            pairs,
            when,
            beat,
            tally,
        } => {
            let puts = pairs
                .into_iter()
                .map(|(score, member)| mark(&key, &member, Mark::Put { score, when, beat }));
            (writing(&key, puts), Shape::Ranked(Ranked::Tally(tally)))
        }
        Sorted::Incr {
            key,
            member,
            by,
            when,
            beat,
        } => {
            let add = mark(&key, &member, Mark::Add { by, when, beat });
            (writing(&key, [add]), Shape::Ranked(Ranked::Score))
        }
        Sorted::Rem { key, members } => {
            let takes = members.iter().map(|member| mark(&key, member, Mark::Take));
            (writing(&key, takes), Shape::Ranked(Ranked::Removed))
        }
        Sorted::Scores { key, members, many } => {
            let scored = match many {
                Many::One => Scored::One,
                Many::Many => Scored::Many,
            };
            (reading(&key, members), Shape::Scores(scored))
        }
        Sorted::Card(key) => (reading(&key, []), Shape::Scores(Scored::Count)),
        Sorted::Read { key, ask, reading } => return Err(Alone::Ranking(key, ask, reading)),
    })
}

/// `mark` on `member` of the sorted set `name` names.
fn mark(name: &[u8], member: &[u8], mark: Mark) -> Op {
    Op::Score {
        scored: part::scores(name).scored(member),
        mark,
    }
}

/// `ops` on the sorted set `name` names, which refuse the other kinds.
fn writing(name: &[u8], ops: impl IntoIterator<Item = Op>) -> How {
    let refuse = refusing(name, Kind::Sorted);
    How::Run(ops.into_iter().chain(refuse).collect())
}

/// A read of what the key `name` holds, and then of the scores of
/// `members` of its sorted set.
fn reading(name: &[u8], members: impl IntoIterator<Item = Vec<u8>>) -> How {
    let scores = part::scores(name);
    let mut keys = Vec::with_capacity(KINDS);
    keys.extend(part::kinds(name));
    keys.extend(
        members
            .into_iter()
            .map(|member| scores.scored(&member).key().to_vec()),
    );
    How::Read(keys)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shown(value: f64) -> Reply {
        score_reply(Score::new(value).unwrap())
    }

    #[test]
    fn scores_read_as_redis_writes_them() {
        assert_eq!(shown(1.0), Reply::text("1"));
        assert_eq!(shown(-2.5), Reply::text("-2.5"));
        assert_eq!(shown(0.1), Reply::text("0.1"));
        assert_eq!(shown(-0.0), Reply::text("0"));
        assert_eq!(shown(f64::INFINITY), Reply::text("inf"));
        assert_eq!(shown(f64::NEG_INFINITY), Reply::text("-inf"));
        assert_eq!(shown(1e21), Reply::text("1e+21"));
        assert_eq!(shown(1.5e-7), Reply::text("1.5e-7"));
        assert_eq!(shown(12_345_678.0), Reply::text("12345678"));
    }
}
