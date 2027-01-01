//! Heights run before they are decided.
//!
//! A height runs on a copy of the ledger, and once it is decided as it was
//! foretold, the ledger takes over what the copy came to: applying is a
//! function of the state, the time and the commands, so it is what the
//! ledger itself would have come to. The copy shares what does not change
//! with the ledger, and has no tree: the ledger brings its own up to date
//! with what the height touched.

use std::mem;

use oleaph_storage::Notes as _;

use super::group::{Hurry, Tries, Trying as _};
use super::{Brink, Ledger, Settled, Spaces, StateTree, Touched};
use crate::checkpoint::Height;
use crate::committee::Vouchers;
use crate::order::Docket;
use crate::rejection::Fault;
use crate::view::Time;

/// How many times something but a height changed what a ledger holds, or how
/// it keeps it: its files were written, or it moved on to another state.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Upkeep(u64);

impl Upkeep {
    /// Counts one more.
    pub(super) const fn count(&mut self) {
        self.0 = self.0.wrapping_add(1);
    }

    const fn is(self, other: Self) -> bool {
        self.0 == other.0
    }
}

/// Always alike: it is not of the state.
impl PartialEq for Upkeep {
    fn eq(&self, _other: &Self) -> bool {
        true
    }
}

impl Eq for Upkeep {}

/// A height to run: when its block was made, and what it holds.
pub(crate) type Coming<'a> = (Time, Vec<&'a Docket>);

/// A copy of a ledger to run its next height on.
#[derive(Debug)]
pub(crate) struct Rehearsing(Box<Ledger>);

/// A copy of a ledger that ran a height the ledger did not.
#[derive(Debug, Clone)]
pub(crate) struct Rehearsed {
    after: Box<Ledger>,
    settled: Vec<Settled>,
}

impl Rehearsing {
    /// A copy of `ledger`, unless it watches for a moment.
    pub(crate) fn of(ledger: &Ledger) -> Option<Self> {
        if ledger.brink != Brink::Unasked {
            return None;
        }
        let mut copy = Ledger {
            state: ledger.state.clone(),
            receipts: ledger.receipts.clone(),
            imports: ledger.imports.clone(),
            apps: ledger.apps.clone(),
            callers: ledger.callers.clone(),
            chances: ledger.chances.clone(),
            tree: StateTree::default(),
            height: ledger.height,
            course: ledger.course,
            writers: ledger.writers.clone(),
            trust: ledger.trust.clone(),
            name: ledger.name.clone(),
            keeping_in: ledger.keeping_in,
            share: ledger.share.clone(),
            terms: ledger.terms.clone(),
            commands: ledger.commands.clone(),
            directing: ledger.directing.clone(),
            touched: Touched::default(),
            done: Vec::new(),
            spaces: Spaces::default(),
            group: ledger.group.clone(),
            tries: Tries::default(),
            hands: ledger.hands,
            taken: ledger.taken,
            before: ledger.before,
            keeping: ledger.keeping,
            brink: Brink::Unasked,
            upkeep: ledger.upkeep,
        };
        // Those the ledger hands out itself.
        let _posted = copy.take_posted();
        let _logged = copy.take_logged();
        Some(Self(Box::new(copy)))
    }

    /// The height it is at.
    pub(crate) const fn height(&self) -> Height {
        self.0.height
    }

    /// Runs the next height, as [`Ledger::run`] does, of which the calls
    /// `foreseen` ran before. Meanwhile it runs the calls of the one `after` it,
    /// if that is known, and returns them. It leaves out the chain of seconds,
    /// which takes the tree: the ledger's goes on from its own.
    ///
    /// # Errors
    ///
    /// As [`Ledger::run`].
    pub(crate) fn run(
        self,
        (time, dockets): Coming<'_>,
        vouchers: &Vouchers,
        (foreseen, after): (Tries, Option<Coming<'_>>),
    ) -> Result<(Rehearsed, Tries), Fault> {
        let mut ledger = self.0;
        ledger.tries = foreseen;
        let began = ledger.open((time, &dockets), vouchers, None)?;
        let beside = after.and_then(|after| Some((after, Self::of(&ledger)?)));
        let earlier = Tries::after(&ledger.tries);
        let close = || ledger.close((time, dockets), vouchers, began);
        let (settled, tries) = match beside {
            None => (close(), None),
            Some(((later, coming), copy)) => oleaph_hands::both(close, || {
                let tries = copy.0.try_calls((later, &coming), (&earlier, Hurry::Later));
                Some(tries)
            }),
        };
        let ran = Rehearsed {
            after: ledger,
            settled: settled?,
        };
        Ok((ran, tries.unwrap_or_default()))
    }
}

impl Rehearsed {
    /// A copy to run the height after on.
    pub(crate) fn next(&self) -> Option<Rehearsing> {
        Rehearsing::of(&self.after)
    }

    /// Has `ledger` go on to what the copy came to, in place of
    /// [`Ledger::pass`], and returns what became of each command: `None`,
    /// and nothing changes, if that is not of the next height, or something
    /// else changed the ledger since it was copied.
    ///
    /// The copy is of `ledger`, and ran what the height holds.
    ///
    /// # Errors
    ///
    /// When a key cannot be read.
    pub(crate) fn adopted_by(self, ledger: &mut Ledger) -> Result<Option<Vec<Settled>>, Fault> {
        let Self { mut after, settled } = self;
        let is_next = ledger.height.next() == Some(after.height);
        if !is_next || !ledger.upkeep.is(after.upkeep) || ledger.brink != Brink::Unasked {
            return Ok(None);
        }
        let eve = ledger.eve(after.receipts.now())?;
        let chained = ledger.before.past(eve);
        mem::swap(ledger, &mut after);
        ledger.before = ledger.before.chained_as(chained);
        ledger.tree = mem::take(&mut after.tree);
        let touched = mem::replace(&mut ledger.touched, mem::take(&mut after.touched));
        ledger.touched.join(touched);
        after.done.append(&mut ledger.done);
        ledger.done = after.done;
        Ok(Some(settled))
    }
}
