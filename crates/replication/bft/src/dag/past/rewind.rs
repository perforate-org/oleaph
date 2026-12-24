//! Playing a shard's heights again up to a moment.

use std::iter::Peekable;

use super::{Replay, Stretch, Unfounded};
use crate::attest::Certificate;
use crate::replica::Ledger;
use crate::view::Time;

/// A replay up to a moment.
///
/// The ledger is the shard's as it was then once a certificate after the
/// moment shows it: that every height up to the moment is there, and that
/// each is the shard's.
#[derive(Debug, Clone)]
pub struct Rewind {
    to: Time,
    replay: Replay,
    /// The ledger at the moment, once a height is past it.
    there: Option<Ledger>,
    /// The time of the last height a certificate showed.
    shown: Time,
}

impl Rewind {
    /// Plays `replay`, which is not past `to`, up to the moment `to`: with
    /// each height whose time is `to` or before, up to the first change in it
    /// that is of after `to`: a transaction across shards may commit past the
    /// time of the height that says so.
    #[must_use]
    pub fn new(replay: Replay, to: Time) -> Self {
        Self {
            to,
            replay: replay.watching(to),
            there: None,
            shown: Time::ZERO,
        }
    }

    /// Whether what it starts from holds a change of after the moment: another
    /// start is needed.
    #[must_use]
    pub fn is_late(&self) -> bool {
        self.replay.is_past(self.to)
    }

    /// Plays `stretch`, or as much of it as it takes: heights it played
    /// already, it passes over.
    ///
    /// # Errors
    ///
    /// As [`Replay::pass`] and [`Replay::show`].
    pub fn play(&mut self, stretch: &Stretch) -> Result<(), Unfounded> {
        let mut words = stretch.words().iter().peekable();
        for passed in stretch.passed() {
            self.show(&mut words)?;
            if self.is_there() {
                return Ok(());
            }
            if passed.height() <= self.replay.height() {
                continue;
            }
            if passed.time() > self.to && self.there.is_none() {
                self.there = Some(self.replay.ledger().clone());
            }
            self.replay.pass(passed)?;
            if self.there.is_none() {
                self.there = self.replay.until().cloned();
            }
        }
        self.show(&mut words)
    }

    /// Checks those of `words` that come next and are of the height it is
    /// at, and passes over those of heights before.
    fn show<'a>(
        &mut self,
        words: &mut Peekable<impl Iterator<Item = &'a Certificate>>,
    ) -> Result<(), Unfounded> {
        let at = self.replay.height();
        while let Some(word) = words.next_if(|word| word.applied().height() <= at) {
            if word.applied().height() == at && self.replay.has_passed() {
                self.replay.show(word)?;
                self.shown = self.replay.now();
            }
        }
        Ok(())
    }

    /// Whether it played enough: a certificate showed a height past the
    /// moment.
    #[must_use]
    pub fn is_there(&self) -> bool {
        self.there.is_some() && self.shown > self.to
    }

    /// The ledger as it was at the moment.
    ///
    /// # Errors
    ///
    /// [`Unfounded::Short`] when it did not play enough.
    pub fn finish(self) -> Result<Ledger, Unfounded> {
        let short = Unfounded::Short(self.shown.get());
        let is_there = self.is_there();
        self.there.filter(|_| is_there).ok_or(short)
    }
}
