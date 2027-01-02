//! What a command reads of the keys, within the memory that the server
//! shares among its clients.
//!
//! A few bytes can ask for as much as a shard holds, so nobody gathers a
//! read before there is room for it. The first try has room for a little; a
//! read that comes to more tells how much, and runs again once that much is
//! held of the store the client's requests count in ([`Load`]).

use std::future::Future;
use std::time::Duration;

use oleaph_client::{Error, Indexed, Indexing, Page, Ranked, Ranking, Watched};
use oleaph_doors::Load;
use oleaph_storage::{
    Abort, Access, Answer as Said, Call, Failure, KeyValue, Op, Quota, Script, Span, WriteBatch,
};

use crate::connection::standing::allowed;
use crate::keyspace::Keyspace;
use crate::refusal::Refusal;

/// The room a read has at first.
const FIRST: usize = 1_048_576;

/// The room a read has where the store is full: too little to count, and
/// enough for most, so that a full store refuses what is large and not
/// everything.
const LEAST: usize = 65_536;

/// The most that one of several reads at once may need: one that needs more
/// waits for its turn.
const NEAR: usize = 16_777_216;

/// How many times a read runs: each time it had less room than it needed,
/// as what it reads grew or was too much to be measured at once.
const MOST_TRIES: usize = 8;

/// How much room a read may ask for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Reach {
    /// A little, as it runs beside others.
    Near,
    /// As much as the store lets it have.
    Far,
}

/// Why a read found nothing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::connection) enum Miss {
    /// There is no room for what it would find.
    Crowded,
    /// Who asks may not do that.
    Barred(Refusal),
    /// The keyspace failed it.
    Failed(Error),
}

impl From<Miss> for Refusal {
    fn from(miss: Miss) -> Self {
        match miss {
            Miss::Crowded => Self::Crowded,
            Miss::Barred(why) => why,
            Miss::Failed(Error::Scattered) => Self::CrossSlot,
            Miss::Failed(error) => error.into(),
        }
    }
}

/// The keys as one command, or a few together, read and change them, as far as
/// who asks may: nothing of a connection reaches them but through here. What they found is
/// held in the store until the [`Load`] this gives back is dropped.
#[derive(Debug)]
pub(in crate::connection) struct Fetch<'keys, K> {
    keyspace: &'keys K,
    access: Option<Access>,
    load: Load,
    reach: Reach,
}

impl<'keys, K: Keyspace> Fetch<'keys, K> {
    /// Reads of `keyspace` by who has `access` to it that `load` counts, which
    /// holds nothing yet.
    pub(super) const fn new(
        (keyspace, access): (&'keys K, Option<Access>),
        load: Load,
        reach: Reach,
    ) -> Self {
        Self {
            keyspace,
            access,
            load,
            reach,
        }
    }

    /// The keys.
    pub(super) const fn keyspace(&self) -> &'keys K {
        self.keyspace
    }

    /// Refuses who asks unless they may do what `needed` says.
    pub(in crate::connection) fn may(&self, needed: Access) -> Result<(), Miss> {
        allowed(self.access, needed).map_err(Miss::Barred)
    }

    /// Refuses who asks unless they may run `script`.
    fn may_run(&self, script: &Script) -> Result<(), Miss> {
        self.may(if script.ops().iter().all(Op::only_reads) {
            Access::Read
        } else {
            Access::Write
        })
    }

    /// What holds what was found.
    pub(in crate::connection) fn into_load(self) -> Load {
        self.load
    }

    /// How many bytes it holds.
    pub(super) const fn held(&self) -> usize {
        self.load.held()
    }

    /// Holds `bytes` more, as for what a command makes of what it read.
    pub(super) fn add(&mut self, bytes: usize) -> Result<(), Miss> {
        let held = self.held().saturating_add(bytes);
        self.load.hold(held).map_err(|_full| Miss::Crowded)
    }

    /// Holds no more than it did when it held `bytes`.
    pub(super) fn back_to(&mut self, bytes: usize) {
        // Less always fits.
        let _less = self.load.hold(bytes.min(self.held()));
    }

    /// The value of `key`.
    pub(in crate::connection) async fn get(&mut self, key: &[u8]) -> Result<Option<Vec<u8>>, Miss> {
        let values = self.get_all(&[key.to_vec()]).await?;
        Ok(values.into_iter().next().flatten())
    }

    /// The values of `keys`, in their order.
    pub(super) async fn get_all(&mut self, keys: &[Vec<u8>]) -> Result<Vec<Option<Vec<u8>>>, Miss> {
        let keyspace = self.keyspace;
        let read = |quota| keyspace.get_all(keys, quota);
        self.fetch(read, |values| {
            weighed(
                values
                    .iter()
                    .map(|value| value.as_ref().map_or(0, Vec::len)),
            )
        })
        .await
    }

    /// Runs `script`: what each operation answered.
    pub(super) async fn run(&mut self, script: Script) -> Result<Vec<Said>, Miss> {
        self.may_run(&script)?;
        let keyspace = self.keyspace;
        let run = |quota| keyspace.run(script.clone(), quota);
        self.fetch(run, |answers| weighed(answers.iter().map(Said::carries)))
            .await
    }

    /// Runs `script` while `watched` stands.
    pub(in crate::connection) async fn run_watching(
        &mut self,
        script: Script,
        watched: Watched,
    ) -> Result<Vec<Said>, Miss> {
        self.may_run(&script)?;
        let keyspace = self.keyspace;
        let run = |quota| keyspace.run_watching(script.clone(), watched.clone(), quota);
        self.fetch(run, |answers| weighed(answers.iter().map(Said::carries)))
            .await
    }

    /// `keys`, watched.
    pub(in crate::connection) async fn watch(&mut self, keys: &[Vec<u8>]) -> Result<Watched, Miss> {
        let keyspace = self.keyspace;
        self.fetch(|quota| keyspace.watch(keys, quota), |_watched| 0)
            .await
    }

    /// The entries of `span`.
    pub(super) async fn range(&mut self, span: &Span) -> Result<Vec<KeyValue>, Miss> {
        let keyspace = self.keyspace;
        self.fetch(
            |quota| keyspace.range(span, quota),
            |entries| {
                weighed(
                    entries
                        .iter()
                        .map(|(key, value)| key.len().saturating_add(value.len())),
                )
            },
        )
        .await
    }

    /// What `ranking` finds.
    pub(super) async fn rank(&mut self, ranking: &Ranking) -> Result<Ranked, Miss> {
        let keyspace = self.keyspace;
        self.fetch(
            |quota| keyspace.rank(ranking, quota),
            |ranked| {
                if let Ranked::Window(members) = ranked {
                    weighed(members.iter().map(|(name, _)| name.len()))
                } else {
                    0
                }
            },
        )
        .await
    }

    /// What `indexing` finds.
    pub(super) async fn index(&mut self, indexing: &Indexing) -> Result<Indexed, Miss> {
        let keyspace = self.keyspace;
        self.fetch(
            |quota| keyspace.index(indexing, quota),
            |indexed| {
                if let Indexed::Window { values, .. } = indexed {
                    weighed(values.iter().map(Vec::len))
                } else {
                    0
                }
            },
        )
        .await
    }

    /// Applies `batch`, which answers nothing.
    pub(super) async fn write(&self, batch: WriteBatch) -> Result<(), Miss> {
        self.may(Access::Write)?;
        self.keyspace.write(batch).await.map_err(Miss::Failed)
    }

    /// A page of the keys, itself no more than a little.
    pub(super) async fn page(&self, start: &[u8]) -> Result<Page, Miss> {
        self.may(Access::Read)?;
        self.keyspace.page(start).await.map_err(Miss::Failed)
    }

    /// Runs `call`, whose reply its interpreter bounds. It ran, whatever it
    /// replied, so its reply is given also where there is no room for it.
    pub(in crate::connection) async fn call(&mut self, call: Call) -> Result<Vec<u8>, Miss> {
        self.may(call.access())?;
        let replied = self.keyspace.call(call).await.map_err(Miss::Failed)?;
        let _uncounted = self.add(replied.len());
        Ok(replied)
    }

    /// Waits for a value in `keys`, `within` that long.
    pub(in crate::connection) async fn blocked(
        &self,
        keys: &[Vec<u8>],
        within: Duration,
    ) -> Result<(), Miss> {
        self.may(Access::Read)?;
        let blocked = self.keyspace.blocked(keys, within).await;
        blocked.map_err(Miss::Failed)
    }

    /// What `read` finds within the room it is given, again with more until
    /// it has enough; it then holds what `weigh` says that weighs, beside
    /// what it held before.
    async fn fetch<T, F>(
        &mut self,
        read: impl Fn(Quota) -> F,
        weigh: impl Fn(&T) -> usize,
    ) -> Result<T, Miss>
    where
        F: Future<Output = Result<T, Error>>,
    {
        self.may(Access::Read)?;
        let before = self.held();
        let mut room = if self.add(FIRST).is_ok() {
            FIRST
        } else {
            LEAST
        };
        for _ in 0..MOST_TRIES {
            let quota = Quota::of(u64::try_from(room).unwrap_or(u64::MAX));
            let found = read(quota).await;
            self.back_to(before);
            let needs = match found {
                Ok(found) => {
                    // What fitted holds no more than was held for it, or is
                    // too little to count.
                    let _uncounted = self.add(weigh(&found));
                    return Ok(found);
                }
                Err(Error::Refused(Abort::Failed(Failure::TooMuch(needs)))) => {
                    usize::try_from(needs).unwrap_or(usize::MAX)
                }
                Err(error) => return Err(Miss::Failed(error)),
            };
            if self.reach == Reach::Near && needs > NEAR {
                return Err(Miss::Crowded);
            }
            self.add(needs)?;
            room = needs;
        }
        self.back_to(before);
        Err(Miss::Crowded)
    }
}

/// What values of these `lengths` weigh together, as a [`Quota`] counts them.
pub(super) fn weighed(lengths: impl Iterator<Item = usize>) -> usize {
    let bytes = lengths.fold(0_u64, |bytes, length| {
        bytes.saturating_add(Quota::weigh(length))
    });
    usize::try_from(bytes).unwrap_or(usize::MAX)
}

#[cfg(test)]
mod tests {
    use futures_util::FutureExt as _;
    use oleaph_doors::{Load, Store};
    use oleaph_storage::{Access, Quota, WriteBatch};

    use super::{FIRST, Fetch, Miss, NEAR, Reach, weighed};
    use crate::keyspace::Keyspace as _;
    use crate::keyspace::memory::Memory;

    /// Keys of which `k` holds `length` bytes.
    fn holding(length: usize) -> Memory {
        let memory = Memory::default();
        let batch = WriteBatch::new().put(b"k".to_vec(), vec![0; length]);
        memory.write(batch).now_or_never().unwrap().unwrap();
        memory
    }

    fn load() -> Load {
        Load::within(&Store::of(8 * NEAR), None)
    }

    #[test]
    fn what_is_found_is_held_beside_what_was() {
        for length in [10, 2 * FIRST] {
            let memory = holding(length);
            let mut fetch = Fetch::new((&memory, Some(Access::Write)), load(), Reach::Far);
            fetch.add(100).unwrap();
            let found = fetch.get(b"k").now_or_never().unwrap().unwrap();
            assert_eq!(found.map(|value| value.len()), Some(length));
            let weight = weighed(std::iter::once(length));
            assert!(weight >= length, "{weight}");
            assert_eq!(fetch.held(), 100 + weight);
            fetch.back_to(100);
            assert_eq!(fetch.held(), 100);
        }
    }

    #[test]
    fn a_read_beside_others_may_need_only_so_much() {
        let beside = usize::try_from(Quota::weigh(0)).unwrap();
        for (length, reach, fits) in [
            (2 * FIRST, Reach::Near, true),
            (NEAR - beside, Reach::Near, true),
            (NEAR - beside + 1, Reach::Near, false),
            (NEAR - beside + 1, Reach::Far, true),
        ] {
            let memory = holding(length);
            let mut fetch = Fetch::new((&memory, Some(Access::Write)), load(), reach);
            let found = fetch.get(b"k").now_or_never().unwrap();
            let found = found.map(|value| value.map(|value| value.len()));
            let expected = if fits {
                Ok(Some(length))
            } else {
                Err(Miss::Crowded)
            };
            assert_eq!(found, expected, "{length} as {reach:?}");
        }
    }
}
