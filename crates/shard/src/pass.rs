//! Going over the keys of one shard, a stretch at a time, for values that
//! expired.

use std::num::NonZeroUsize;

use oleaph_storage::{Deadline, KvStateOn, Medium, Version};

use crate::Shard;

/// How many keys one look takes in.
const LOOKED: NonZeroUsize = NonZeroUsize::new(1024).unwrap();

/// How far a pass over the keys of a shard came. It begins at the first.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReapPass(Course);

/// Where one is.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Course {
    /// It goes on.
    Going {
        /// From this key.
        from: Vec<u8>,
        /// The version the shard was at when it began; `None` before.
        began: Option<Version>,
        /// When the first value of those it saw expires, if any does.
        soonest: Option<Deadline>,
    },
    /// It saw all that the shard holds at this version, where nothing expires
    /// before a moment, if ever.
    Whole(Version, Option<Deadline>),
}

impl Default for Course {
    fn default() -> Self {
        Self::Going {
            from: Vec::new(),
            began: None,
            soonest: None,
        }
    }
}

/// When to look on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum LookOn {
    /// At once: many of the values had expired, so more may have.
    Soon,
    /// On the next round.
    Later,
}

/// What a look found.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Reapable {
    /// How far the pass is.
    pub pass: ReapPass,
    /// The keys whose values have expired.
    pub keys: Vec<Vec<u8>>,
    /// When to look on.
    pub next: LookOn,
}

impl ReapPass {
    /// Whether nothing of a shard at `version` can have expired at `now`, by
    /// what it saw.
    #[must_use]
    pub fn rests(&self, version: Version, now: Deadline) -> bool {
        match &self.0 {
            Course::Going { .. } => false,
            Course::Whole(at, until) => *at == version && until.is_none_or(|until| until > now),
        }
    }

    /// Whether something of a shard still at `version` has expired at `now`, by
    /// what it saw: no command came since to tell the shard what time it is.
    #[must_use]
    pub fn is_due(&self, version: Version, now: Deadline) -> bool {
        matches!(&self.0, Course::Whole(at, Some(until)) if *at == version && *until <= now)
    }

    /// Looks at the next keys of `shard` in `kv`, for those that expired at
    /// `now`. Those the shard does not hold are swept, not reaped.
    ///
    /// # Errors
    ///
    /// When `kv` cannot be read.
    pub fn look<M: Medium>(
        self,
        (shard, kv): (&Shard, &KvStateOn<M>),
        now: Deadline,
    ) -> Result<Reapable, M::Error> {
        let version = kv.version();
        if self.rests(version, now) {
            return Ok(Reapable {
                pass: self,
                keys: Vec::new(),
                next: LookOn::Later,
            });
        }
        let (from, began, seen) = match self.0 {
            Course::Going {
                from,
                began,
                soonest,
            } => (from, began.unwrap_or(version), soonest),
            Course::Whole(..) => (Vec::new(), version, None),
        };
        let mut expired = kv.expired(&from, LOOKED.get(), now)?;
        expired.keys.retain(|key| shard.keys().contains(key));
        let many = expired.keys.len() >= LOOKED.get() >> 2;
        // Those that expired are there until they are removed.
        let due = (!expired.keys.is_empty()).then_some(now);
        let soonest = [seen, expired.soonest, due].into_iter().flatten().min();
        let (pass, next) = match expired.next {
            Some(on) => {
                let pass = Course::Going {
                    from: on,
                    began: Some(began),
                    soonest,
                };
                (pass, if many { LookOn::Soon } else { LookOn::Later })
            }
            None if began == version => (Course::Whole(version, soonest), LookOn::Later),
            None => (Course::default(), LookOn::Later),
        };
        Ok(Reapable {
            pass: Self(pass),
            keys: expired.keys,
            next,
        })
    }
}

#[cfg(test)]
mod tests {
    use oleaph_storage::{
        AnyMedium, Command, Deadline, End, KvStateOn, Lifetime, Outcome, Span, Version, WriteBatch,
    };

    use super::{Course, LOOKED, LookOn, ReapPass, Reapable};
    use crate::{Epoch, Shard, ShardId, SpaceId};

    /// A shard of the keys before `m`.
    struct Half {
        shard: Shard,
        kv: KvStateOn<AnyMedium>,
    }

    impl Half {
        fn new() -> Self {
            let span = Span::new("", End::Before(b"m".to_vec())).unwrap();
            Self {
                shard: Shard::new(SpaceId::DEFAULT, ShardId::FIRST, span, Epoch::new(1)),
                kv: KvStateOn::default(),
            }
        }

        fn write(&mut self, batch: WriteBatch) {
            let version = Version::new(self.kv.version().get().strict_add(1));
            let applied = self.kv.apply(version, Command::Kv(batch));
            assert!(matches!(applied, Ok(Outcome::Committed(_))), "{applied:?}");
        }

        fn look(&self, pass: ReapPass, now: u64) -> Reapable {
            let now = Deadline::from_millis(now);
            pass.look((&self.shard, &self.kv), now).unwrap()
        }
    }

    fn till(millis: u64) -> Lifetime {
        Lifetime::Until(Deadline::from_millis(millis))
    }

    /// As many keys as two looks and one more take in, the first `ending` of
    /// which hold values until 5.
    fn many(ending: usize) -> WriteBatch {
        let keys = 0..=LOOKED.get() << 1;
        keys.fold(WriteBatch::new(), |batch, key| {
            let ends = if key < ending { till(5) } else { till(90) };
            batch.put_for(format!("k{key:05}"), "1", ends)
        })
    }

    #[test]
    fn only_keys_the_shard_holds_are_reaped() {
        let mut half = Half::new();
        // `z` is on its way between two shards.
        let batch = ["a", "z"].iter();
        let batch = batch.fold(WriteBatch::new(), |batch, key| {
            batch.put_for(*key, "1", till(5))
        });
        half.write(batch);
        assert_eq!(half.look(ReapPass::default(), 6).keys, [b"a"]);
        let early = half.look(ReapPass::default(), 4).keys;
        assert_eq!(early, [[0_u8; 0]; 0], "in time");
    }

    #[test]
    fn a_pass_goes_on_where_it_was_and_then_rests() {
        let mut half = Half::new();
        half.write(many(0));
        let mut pass = ReapPass::default();
        for _ in 0..3 {
            assert!(!pass.rests(half.kv.version(), Deadline::ZERO));
            let found = half.look(pass, 1);
            assert_eq!((found.keys.len(), found.next), (0, LookOn::Later));
            pass = found.pass;
        }
        let version = half.kv.version();
        assert_eq!(
            pass,
            ReapPass(Course::Whole(version, Some(Deadline::from_millis(90))))
        );
        let rests = |at, now| pass.rests(at, Deadline::from_millis(now));
        let is_due = |at, now| pass.is_due(at, Deadline::from_millis(now));
        let later = Version::new(version.get().strict_add(1));
        assert!(!is_due(version, 89), "none expired");
        assert!(is_due(version, 90), "one did");
        assert!(!is_due(later, 90), "a write told the shard the time");
        assert!(
            !ReapPass::default().is_due(version, Deadline::MAX),
            "not seen yet"
        );
        assert!(rests(version, 89));
        assert!(!rests(version, 90), "one expired");
        assert!(!rests(later, 1), "one was written");
        assert_eq!(half.look(pass.clone(), 89).pass, pass, "it stays so");
        // Then it begins again.
        assert_eq!(half.look(pass, 90).keys.len(), LOOKED.get());
    }

    #[test]
    fn a_pass_does_not_rest_on_what_was_written_or_expired_meanwhile() {
        let mut half = Half::new();
        half.write(many(1));
        let first = half.look(ReapPass::default(), 6);
        assert_eq!(first.keys.len(), 1);
        let second = half.look(first.pass, 6);
        let mut whole = half.look(second.pass.clone(), 6).pass;
        let version = half.kv.version();
        assert!(
            !whole.rests(version, Deadline::from_millis(6)),
            "one is left"
        );
        half.write(WriteBatch::new().put_for("a", "1", till(7)));
        whole = half.look(second.pass, 6).pass;
        assert_eq!(whole, ReapPass::default());
    }

    #[test]
    fn the_more_expired_the_sooner_it_looks_on() {
        let quarter = LOOKED.get() >> 2;
        for (ending, next) in [(quarter, LookOn::Soon), (quarter - 1, LookOn::Later)] {
            let mut half = Half::new();
            half.write(many(ending));
            assert_eq!(half.look(ReapPass::default(), 6).next, next, "{ending}");
        }
        let mut few = Half::new();
        few.write(WriteBatch::new().put_for("a", "1", till(5)));
        assert_eq!(
            few.look(ReapPass::default(), 6).next,
            LookOn::Later,
            "no more"
        );
    }
}
