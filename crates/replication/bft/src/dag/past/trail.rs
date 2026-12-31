//! The heights a member applied lately, for its node to keep a record of
//! the shard elsewhere.
//!
//! A [`Trail`] holds the heights until the node says the record has them,
//! up to so many bytes: past that, the oldest go, and the record goes on
//! from the state the member settled on last. The heights after that one stay
//! however many bytes they take, or the record could not go on from it: while
//! the shard writes more between two states than a trail holds, no state would
//! do. The member holds the blocks they came of as long. With the heights go the certificates that
//! show them ([`Replay::show`]), as few as do: each names every version its
//! state keeps, so one in a thousand versions leaves none unseen.
//!
//! [`Replay::show`]: super::Replay::show

use std::collections::{BTreeMap, VecDeque};

use oleaph_storage::Version;

use super::{Passed, Stretch};
use crate::checkpoint::Height;
use crate::dag::Certificate;
use crate::view::Time;

/// How many versions apart the certificates a trail keeps are at most, if
/// the committee signs often enough: well within what a state keeps.
const APART: u64 = 1024;

/// How many states a trail remembers the time of at least: more than a member
/// keeps.
const STATES: usize = 4;

/// What a trail holds past a height.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Trailed {
    /// The next heights.
    Heights(Stretch),
    /// The next height is gone: the oldest one held comes after this one.
    Gone(Height),
}

/// The heights a member applied lately.
#[derive(Debug)]
pub(in crate::dag) struct Trail {
    /// How many bytes of heights it holds at most, but for those after
    /// `settled`.
    limit: u64,
    bytes: u64,
    /// The height before the first it holds.
    after: Height,
    passed: VecDeque<Passed>,
    /// Certificates of heights the member applied, each with the version
    /// of the state there.
    words: Vec<(Version, Certificate)>,
    /// A certificate of a height the member did not apply yet.
    ahead: Option<Certificate>,
    /// The state the member settled on last, or started from.
    settled: Height,
    /// When the shard kept its last states.
    states: BTreeMap<Height, Time>,
}

impl Trail {
    /// The trail of a member whose ledger is at `height`, of time `time`,
    /// which holds up to `limit` bytes, and what comes after the last state.
    pub(in crate::dag) fn new(limit: u64, height: Height, time: Time) -> Self {
        Self {
            limit,
            bytes: 0,
            after: height,
            passed: VecDeque::new(),
            words: Vec::new(),
            ahead: None,
            settled: height,
            states: BTreeMap::from([(height, time)]),
        }
    }

    /// Notes that the ledger moved on to a state at `height`, of time
    /// `time`, without applying the heights before it.
    pub(in crate::dag) fn leap(&mut self, height: Height, time: Time) {
        *self = Self::new(self.limit, height, time);
    }

    /// Adds a height the ledger applied.
    pub(in crate::dag) fn pass(&mut self, passed: Passed) {
        if passed.kept().is_some() {
            let _new = self.states.insert(passed.height(), passed.time());
        }
        self.bytes = self.bytes.saturating_add(passed.len());
        self.passed.push_back(passed);
        self.shorten();
    }

    /// Notes that the member settled on the state at `height`, for the record
    /// to go on from.
    pub(in crate::dag) fn settle(&mut self, height: Height) {
        self.settled = self.settled.max(height);
        self.shorten();
    }

    /// Lets go of what it holds too much of, the oldest first.
    fn shorten(&mut self) {
        let settled = self.settled;
        while self.states.len() > STATES
            && let Some(oldest) = self.states.first_entry()
            && *oldest.key() < settled
        {
            let _time = oldest.remove();
        }
        while self.bytes > self.limit
            && let Some(first) = self.passed.front()
            && first.height() <= settled
            && self.drop_first()
        {}
    }

    /// Notes `certificate`, now that the ledger is at `height`, whose state
    /// has version `version`.
    ///
    /// One of a height ahead waits until the ledger is there, and takes no
    /// other's place: a member that never catches up with the committee
    /// would show nothing.
    pub(in crate::dag) fn word(
        &mut self,
        certificate: &Certificate,
        height: Height,
        version: Version,
    ) {
        let of = certificate.applied().height();
        if of > height {
            let _waiting = self.ahead.get_or_insert_with(|| certificate.clone());
        } else if self
            .words
            .last()
            .is_none_or(|(_, last)| last.applied().height() < of)
        {
            // Its state is one of the last few: the version now is close.
            self.show(version, certificate.clone());
        }
    }

    /// Notes that the ledger reached `height`, whose state has version
    /// `version`: a certificate of it may have waited.
    pub(in crate::dag) fn reach(&mut self, height: Height, version: Version) {
        if let Some(ahead) = self
            .ahead
            .take_if(|ahead| ahead.applied().height() <= height)
        {
            self.word(&ahead, height, version);
        }
    }

    /// Adds `certificate` of a state of version `version` to those it keeps,
    /// in place of the last if that is not needed between the two: neither
    /// to leave no version unseen, nor to show a state the shard kept,
    /// which only one before the next it kept does.
    fn show(&mut self, version: Version, certificate: Certificate) {
        let before = self.words.len().checked_sub(2);
        if let Some((close, before)) = before.and_then(|before| self.words.get(before)) {
            let is_close = version.get().saturating_sub(close.get()) <= APART;
            let between = before.applied().height()..certificate.applied().height();
            if is_close && self.states.range(between).next().is_none() {
                drop(self.words.pop());
            }
        }
        self.words.push((version, certificate));
    }

    /// The heights after `after`, up to about `bytes` of them and one at
    /// least, with the certificates of heights after `shown` they reach. It
    /// lets go of those up to `after` and `shown`, which the record has.
    pub(in crate::dag) fn past(&mut self, after: Height, shown: Height, bytes: u64) -> Trailed {
        self.release(after, shown);
        if after < self.after {
            return Trailed::Gone(self.after);
        }
        let mut taken = 0_u64;
        let passed: Vec<Passed> = self
            .passed
            .iter()
            .take_while(|passed| {
                let fits = taken < bytes;
                taken = taken.saturating_add(passed.len());
                fits
            })
            .cloned()
            .collect();
        let last = passed.last().map_or(after, Passed::height);
        let words = self.words.iter().map(|(_, word)| word);
        let words = words.filter(|word| (after..=last).contains(&word.applied().height()));
        let words = words.filter(|word| word.applied().height() > shown);
        let words = words.cloned().collect();
        Trailed::Heights(Stretch::new(passed, words))
    }

    /// How many bytes the heights it holds take: those not recorded yet, as
    /// far as it was told.
    pub(in crate::dag) const fn bytes(&self) -> u64 {
        self.bytes
    }

    /// Lets go of the heights up to `height`, and of the certificates of
    /// those up to `shown`, which the record has.
    fn release(&mut self, height: Height, shown: Height) {
        while self
            .passed
            .front()
            .is_some_and(|first| first.height() <= height)
            && self.drop_first()
        {}
        // The last one stays, to tell which come after it.
        let last = self.words.last().map(|(_, word)| word.applied().height());
        self.words.retain(|(_, word)| {
            let of = word.applied().height();
            of > shown || Some(of) == last
        });
    }

    /// When the shard kept the state at `height`, if that is one of the
    /// last.
    pub(in crate::dag) fn kept(&self, height: Height) -> Option<Time> {
        self.states.get(&height).copied()
    }

    /// Lets go of the first height: whether it held one.
    fn drop_first(&mut self) -> bool {
        let Some(first) = self.passed.pop_front() else {
            return false;
        };
        self.after = first.height();
        self.bytes = self.bytes.saturating_sub(first.len());
        true
    }
}
