//! Who holds which lock, as a namespace keeps it.
//!
//! Each hold is a key of its own beside the others of its lock, so one is
//! taken in a transaction that reads them all, on the one shard they lie on.
//! That a holder is still there is another key, which expires unless it is
//! renewed: once it is gone it never comes back, and whatever that holder held
//! is free. The shard's own clock tells, so no two clocks are compared.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use leaph_sql::Hold;
use oleaph_client::{Coordinator, Direct, Error, Shards, Transacted};
use oleaph_query::Value;
use oleaph_shard::NamespaceId;
use oleaph_storage::{Answer, End, Ends, Lives, Op, Renew, Script, Span, When, WriteBatch, group};

/// How long a holder is there after it last said so.
pub(super) const TERM: Duration = Duration::from_secs(20);

/// How often a transaction that takes a lock is begun anew while others are
/// in the way.
const TRIES: u32 = 32;

/// How many holders are asked what they wait for, in search of a circle.
const MOST_ASKED: usize = 64;

/// The bytes of a [`Name`], of the hold after it, and of a [`Holder`].
const NAMED: usize = 9;
const WISHED: usize = 10;
const HELD_BY: usize = 16;

/// What a lock is called.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Name([u8; NAMED]);

impl Name {
    /// The one that a query for its keys gave: a big number, or two small
    /// ones, which are never the same lock.
    pub(super) fn of(keys: &[Value]) -> Option<Self> {
        let mut name = [0; NAMED];
        let (kind, number) = name.split_first_mut()?;
        match *keys {
            [Value::Int64(one)] => {
                *kind = 1;
                number.copy_from_slice(&one.to_be_bytes());
            }
            [Value::Int32(first), Value::Int32(second)] => {
                *kind = 2;
                let (high, low) = number.split_at_mut_checked(4)?;
                high.copy_from_slice(&first.to_be_bytes());
                low.copy_from_slice(&second.to_be_bytes());
            }
            _ => return None,
        }
        Some(Self(name))
    }
}

/// A lock, and how it is held or is to be.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(in crate::connection) struct Wish {
    name: Name,
    hold: Hold,
}

impl Wish {
    /// To have `hold` of the lock called `name`.
    pub(super) const fn new(name: Name, hold: Hold) -> Self {
        Self { name, hold }
    }

    /// Whether nobody else may have the lock as `other` does.
    fn excludes(self, other: Hold) -> bool {
        self.hold == Hold::Exclusive || other == Hold::Exclusive
    }

    fn bytes(self) -> [u8; WISHED] {
        let mut bytes = [0; WISHED];
        if let Some((hold, name)) = bytes.split_last_mut() {
            name.copy_from_slice(&self.name.0);
            *hold = byte(self.hold);
        }
        bytes
    }

    fn read(bytes: &[u8]) -> Option<Self> {
        let (hold, name) = bytes.split_last()?;
        Some(Self {
            name: Name(name.try_into().ok()?),
            hold: match hold {
                0 => Hold::Exclusive,
                1 => Hold::Shared,
                _ => return None,
            },
        })
    }
}

/// `hold` as it is written.
fn byte(hold: Hold) -> u8 {
    u8::from(hold == Hold::Shared)
}

/// Who holds locks: a connection, for as long as it holds any.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Holder([u8; HELD_BY]);

impl Holder {
    /// One that is no other, by `random` bytes.
    pub(super) const fn new(random: [u8; HELD_BY]) -> Self {
        Self(random)
    }
}

/// What came of trying to take a lock.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Tried {
    /// It is held.
    Taken,
    /// These hold it, so that it cannot be.
    Barred(BTreeSet<Holder>),
}

/// The locks of a namespace, as one holder reaches them.
#[derive(Debug)]
pub(super) struct Kept<'a, S> {
    shards: &'a S,
    namespace: NamespaceId,
    me: Holder,
}

impl<S> Clone for Kept<'_, S> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<S> Copy for Kept<'_, S> {}

impl<'a, S: Shards> Kept<'a, S> {
    /// Those of `namespace` on `shards`, as `me` reaches them.
    pub(super) const fn new(shards: &'a S, namespace: NamespaceId, me: Holder) -> Self {
        Self {
            shards,
            namespace,
            me,
        }
    }

    /// The holder says that it is there, for the first time.
    pub(super) async fn enter(self) -> Result<(), Error> {
        let here = Op::Put {
            key: group::holder(&self.me.0),
            value: Vec::new(),
            when: When::Always,
            lives: Lives::Ending(Ends::After(TERM)),
        };
        self.run(here).await.map(drop)
    }

    /// The holder says that it is still there: whether it was, for all others
    /// too. If not, it holds nothing any more.
    pub(super) async fn stay(self) -> Result<bool, Error> {
        let still = Op::Expire {
            key: group::holder(&self.me.0),
            ends: Ends::After(TERM),
            when: Renew::Always,
        };
        Ok(self.run(still).await? == Some(Answer::Integer(1)))
    }

    /// Says what the holder waits for, if it does, to those who may wait for
    /// it.
    pub(super) async fn wait_for(self, wish: Option<Wish>) -> Result<(), Error> {
        let waits = Op::Put {
            key: group::holder(&self.me.0),
            value: wish.map_or_else(Vec::new, |wish| wish.bytes().to_vec()),
            when: When::Present,
            lives: Lives::AsBefore,
        };
        self.run(waits).await.map(drop)
    }

    /// The holder is there no more.
    pub(super) async fn leave(self, held: impl Iterator<Item = Wish>) -> Result<(), Error> {
        let gone = Op::Take {
            key: group::holder(&self.me.0),
        };
        let _was = self.run(gone).await?;
        for wish in held {
            self.give_back(wish).await?;
        }
        Ok(())
    }

    async fn run(self, op: Op) -> Result<Option<Answer>, Error> {
        let direct = Direct::new(self.shards);
        let script = Script::new().then(op);
        let answers = direct.run(self.namespace, script).await?;
        Ok(answers.into_iter().next())
    }

    /// The key that says that `holder` has what it wished.
    fn key(wish: Wish, holder: Holder) -> Vec<u8> {
        let kept = group::lock(&wish.name.0);
        [&kept[..], &[byte(wish.hold)], &holder.0].concat()
    }

    /// The key that says that this holder has `wish`.
    pub(super) fn own(self, wish: Wish) -> Vec<u8> {
        Self::key(wish, self.me)
    }

    /// Takes `wish`, unless others are in the way.
    pub(super) async fn take(self, wish: Wish) -> Result<Tried, Error> {
        for tried in 0..TRIES {
            let mut taking = Coordinator::new(self.shards).begin(self.namespace);
            let held = taking.scan_in(self.namespace, &span(wish.name)?).await?;
            let held = held.into_iter().filter_map(|(key, _)| hold_of(&key));
            let barring: Vec<_> = held
                .filter(|(hold, holder)| *holder != self.me && wish.excludes(*hold))
                .collect();
            let holders = barring.iter().map(|(_, holder)| *holder);
            let there = self.there(holders.collect()).await?;
            if !there.is_empty() {
                return Ok(Tried::Barred(there.into_keys().collect()));
            }
            for (hold, holder) in barring {
                let gone = Wish {
                    name: wish.name,
                    hold,
                };
                taking.delete(&Self::key(gone, holder)).await?;
            }
            taking.put(&self.own(wish), Vec::new()).await?;
            if let Transacted::Committed(_) = taking.commit().await {
                return Ok(Tried::Taken);
            }
            self.shards.pause(after(tried)).await;
        }
        Err(Error::Contended)
    }

    /// Those of `holders` who are still there, with what each waits for.
    async fn there(
        self,
        holders: BTreeSet<Holder>,
    ) -> Result<BTreeMap<Holder, Option<Wish>>, Error> {
        if holders.is_empty() {
            return Ok(BTreeMap::new());
        }
        let keys: Vec<_> = holders
            .iter()
            .map(|holder| group::holder(&holder.0))
            .collect();
        let direct = Direct::new(self.shards);
        let told = direct.get_all(self.namespace, &keys).await?;
        let told = holders.into_iter().zip(told);
        let told = told.filter_map(|(holder, told)| Some((holder, Wish::read(&told?))));
        Ok(told.collect())
    }

    /// Gives back `wish`, which it holds.
    pub(super) async fn give_back(self, wish: Wish) -> Result<(), Error> {
        let given = WriteBatch::new().delete(self.own(wish));
        let direct = Direct::new(self.shards);
        direct.write(self.namespace, given).await.map(drop)
    }

    /// Whether this holder, which waits for those `barring` it, is to give up
    /// as each of a circle waits for the next: the least of them does, and it
    /// alone, so the way is followed only through holders that are more.
    pub(super) async fn is_to_yield(self, barring: BTreeSet<Holder>) -> Result<bool, Error> {
        let mut seen = barring.clone();
        let mut next = barring;
        while !next.is_empty() && seen.len() <= MOST_ASKED {
            next.retain(|holder| *holder > self.me);
            let mut further = BTreeSet::new();
            let there = self.there(next).await?.into_iter();
            for (holder, wish) in there.filter_map(|(holder, wish)| Some((holder, wish?))) {
                further.extend(self.barring(holder, wish).await?);
            }
            if further.contains(&self.me) {
                return Ok(true);
            }
            next = further.difference(&seen).copied().collect();
            seen.extend(further);
        }
        Ok(false)
    }

    /// Those who hold what `holder` wishes so that it cannot have it.
    async fn barring(
        self,
        holder: Holder,
        wish: Wish,
    ) -> Result<impl Iterator<Item = Holder>, Error> {
        let direct = Direct::new(self.shards);
        let held = direct.range(self.namespace, &span(wish.name)?).await?;
        let held = held.into_iter().filter_map(|(key, _)| hold_of(&key));
        let others = held.filter(move |(hold, by)| *by != holder && wish.excludes(*hold));
        Ok(others.map(|(_, by)| by))
    }
}

/// Where the holds of the lock `name` are.
fn span(name: Name) -> Result<Span, Error> {
    let from = group::lock(&name.0);
    let to = [&from[..], &[u8::MAX]].concat();
    Span::new(from, End::Before(to)).ok_or_else(|| Error::Failed("a lock has no keys".to_owned()))
}

/// How a lock is held, and by whom, as `key` says.
fn hold_of(key: &[u8]) -> Option<(Hold, Holder)> {
    let (rest, holder) = key.split_last_chunk()?;
    let place = rest.len().checked_sub(WISHED)?;
    let wish = Wish::read(rest.get(place..)?)?;
    Some((wish.hold, Holder(*holder)))
}

/// How long to wait before the next try, after `tried` others.
pub(super) fn after(tried: u32) -> Duration {
    const FIRST: Duration = Duration::from_millis(5);
    const MOST: Duration = Duration::from_millis(250);
    let more = 1_u32.checked_shl(tried).unwrap_or(u32::MAX);
    FIRST.saturating_mul(more).min(MOST)
}
