//! The calls of a height, run before their turn on a ledger.

use std::num::NonZeroUsize;

use oleaph_storage::{Call, Deadline, Left};

use super::running::Board;
use super::tries::run_calls;
use super::{Hurry, Tries};
use crate::order::{Asked, Docket, Ingress, Order};
use crate::replica::imports::moment;
use crate::replica::ledger::Ledger;
use crate::replica::ledger::runs::awaiting;
use crate::replica::rules::Commands;
use crate::replica::rules::calls::may;
use crate::replica::rules::writers::Admit;
use crate::view::Time;

/// What runs the calls of a height before their turn.
pub(in crate::replica::ledger) trait Trying {
    /// Runs the calls that those of a height, in a block made at the time
    /// with them, ask of apps: nothing changes.
    fn try_calls(&self, height: (Time, &[&Docket])) -> Tries;

    /// Has other threads run those of the height after on this, a copy of what
    /// the one before it began from, once the calls of that, `earlier`, ran.
    fn foresee(self, height: (Time, Vec<Docket>), earlier: &Tries) -> Tries;
}

/// How they run there.
trait Calls {
    /// Runs the calls of a height as fast as is asked, on what those before it
    /// left, and tells `board` of each: gives what they left.
    fn run_on(&self, height: (Time, &[&Docket]), pace: (Left, Hurry), board: &Board) -> Left;

    /// Whether the call is likely to run at the moment beside it, its turn: the
    /// ingress that carries it, with what that asks, did not yet, and its
    /// sender may ask it.
    fn is_open_to(&self, by: (&Ingress, &Asked), turn: (&Call, Deadline)) -> bool;
}

impl Trying for Ledger {
    fn try_calls(&self, height: (Time, &[&Docket])) -> Tries {
        let board = Board::default();
        let left = self.run_on(height, (Left::default(), Hurry::Now), &board);
        Tries::ran(board, left)
    }

    fn foresee(self, (time, dockets): (Time, Vec<Docket>), earlier: &Tries) -> Tries {
        Tries::running(earlier, move |left, board| {
            let dockets: Vec<&Docket> = dockets.iter().collect();
            self.run_on((time, &dockets), (left, Hurry::Later), board)
        })
    }
}

impl Calls for Ledger {
    fn run_on(
        &self,
        (time, dockets): (Time, &[&Docket]),
        (before, hurry): (Left, Hurry),
        board: &Board,
    ) -> Left {
        if self.hands == NonZeroUsize::MIN || self.commands != Commands::KeyValue {
            return Left::default();
        }
        let gists = dockets.iter().filter_map(|docket| {
            let gist = docket.read(self.legend()).ok()?;
            matches!(**gist, Order::Command(_) | Order::Batch(_)).then_some(gist)
        });
        let gists: Vec<_> = gists.collect();
        let spoken = gists.iter().filter_map(|gist| {
            let spoken = gist.spoken((self.state.shard(), &self.callers), time, &self.trust);
            spoken.ok()
        });
        let asks: Vec<_> = spoken
            .flatten()
            .filter_map(|(ingress, asked)| Some((ingress, asked, asked.call()?)))
            .filter(|(_, _, call)| !call.awaits_draw())
            .collect();
        let calls = asks.iter().map(|(ingress, _, call)| (ingress.id(), *call));
        let calls: Vec<_> = calls.collect();
        let now = moment(self.receipts.now().max(time));
        let at = (now, self.chances.chance());
        let trials = self.state.kv().trials_after(at, before);
        run_calls(&calls, (self.hands, hurry), board, |place| {
            let (ingress, asked, call) = asks.get(place)?;
            let open = self.is_open_to((ingress, asked), (call, now));
            open.then(|| self.state.try_call(&trials, &awaiting(Call::clone(call))))?
        });
        trials.into_left()
    }

    fn is_open_to(
        &self,
        (ingress, asked): (&Ingress, &Asked),
        (call, now): (&Call, Deadline),
    ) -> bool {
        let sender = ingress.sender();
        let credence = self.credence(asked).owing(self.shard(), &self.apps);
        let vouched = |asks: &Call| credence.takes(self.state.kv(), asks, (sender, now));
        self.writers.admit(sender) != Admit::Forbidden
            && self.fresh(ingress).is_ok()
            && may(call, sender, vouched).is_ok()
    }
}
