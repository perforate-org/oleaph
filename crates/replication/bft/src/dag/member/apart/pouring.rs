//! When a member hands a height over to be applied: in turn, and once it has
//! its random value, if it is to have one. The member does its part in making
//! those with its [`Dealer`].

use std::collections::BTreeSet;
use std::io;
use std::path::Path;

use oleaph_beacon::{Answer, Dealer, Draws, Sitting, Talk};
use oleaph_consensus::NodeId;

use super::Until;
use crate::checkpoint::Height;
use crate::committee::Vouchers;
use crate::dag::member::runner::Due;
use crate::dag::member::{Done, Gathered, Holders, Member};
use crate::dag::{Config, Event, Given, Message};
use crate::order::{Drew, Order, chances};
use crate::replica::Ledger;

/// The part of the member of `config` in the random values of the heights after
/// those of `ledger`: it keeps its shares below `dir`.
///
/// # Errors
///
/// When the shares it kept cannot be read.
pub(in crate::dag::member) fn dealer(
    dir: &Path,
    config: &Config,
    ledger: &Ledger,
) -> io::Result<Dealer<Due>> {
    let seat = (config.node(), chances::sitting(config.vouchers()));
    Dealer::open(dir, seat, (ledger.draws().clone(), ledger.height().get()))
}

/// What hands heights over as their values come.
pub(in crate::dag::member) trait Pours {
    /// Has its dealer go on from what its ledger says, of which `height` is the
    /// last height it committed: none waits any more.
    fn deal_from(&mut self, height: Height);

    /// Has `due`, the height after the last that it committed, wait for its
    /// turn, and its value if it has one: what to tell the others for that.
    fn queue(&mut self, due: Due) -> Vec<(NodeId, Message)>;

    /// Asks the others for the shares that the heights which wait lack.
    fn ask_shares(&self) -> Vec<(NodeId, Message)>;

    /// Learns what `from` said of the random values of heights.
    ///
    /// # Errors
    ///
    /// When its shares cannot be written down, or a height not be applied.
    fn draw(&mut self, from: NodeId, heard: Talk, done: &mut Done) -> oleaph_wal::Result<()>;

    /// Hands over the heights that are next and lack no value, and returns what
    /// the consensus is to learn of those that ran.
    ///
    /// # Errors
    ///
    /// When a height could not be applied.
    fn pour(&mut self, done: &mut Done) -> io::Result<Gathered>;

    /// Does its part in the random values to come, and returns what its blocks
    /// are to carry for them.
    ///
    /// # Errors
    ///
    /// When its shares cannot be written down.
    fn deal(&mut self, done: &mut Done) -> io::Result<Vec<Event>>;

    /// The last height that it handed over to be applied.
    fn poured(&self) -> Height;

    /// Learns that `drew` drew at `height`, which had no value: returns what
    /// asks for one, if the member is one of those to have the next height do
    /// so.
    fn asks(&self, drew: BTreeSet<Drew>, height: Height) -> Option<Given>;
}

impl Pours for Member {
    fn deal_from(&mut self, height: Height) {
        let draws = self.holding.ledger().draws().clone();
        let sitting = chances::sitting(self.config.vouchers());
        self.dealer.restart(sitting, (draws, height.get()));
    }

    fn queue(&mut self, due: Due) -> Vec<(NodeId, Message)> {
        let vouchers = self.config.vouchers();
        let height = due.load().height();
        let read = |of: &Due, draws: &mut Draws, sitting: &Sitting| {
            chances::pass((draws, sitting), (height, of.load().dockets()), vouchers)
        };
        let shares = self.dealer.commit((height.get(), due), read);
        self.to_others(shares.map(Message::Talk))
    }

    fn ask_shares(&self) -> Vec<(NodeId, Message)> {
        self.to_others(self.dealer.lacks().map(Message::Talk))
    }

    fn draw(&mut self, from: NodeId, heard: Talk, done: &mut Done) -> oleaph_wal::Result<()> {
        let answer = match self.dealer.heard(from, heard)? {
            Answer::Shares(shares) => Some(Message::Talk(shares)),
            Answer::State => self.shown(),
            Answer::Nothing | _ => None,
        };
        done.sends.extend(answer.map(|answer| (from, answer)));
        if self.closing.is_some() {
            return Ok(());
        }
        if let Gathered::On(learned) = self.pour(done)? {
            self.due.extend(learned);
            let dealt = self.deal(done)?;
            self.due.extend(dealt);
        }
        self.catch_up(&Holders::default(), done)
    }

    fn pour(&mut self, done: &mut Done) -> io::Result<Gathered> {
        let mut events = Vec::new();
        while let Some((due, value)) = self.dealer.take() {
            let changes = due.load().changes();
            self.applier.hand(due.drawing(value))?;
            // A change of the committee may end the epoch: whether it does is
            // to be known before a height after it runs.
            if changes {
                match self.gather(Until::All, done)? {
                    Gathered::On(learned) => events.extend(learned),
                    Gathered::Ended => return Ok(Gathered::Ended),
                }
            }
        }
        Ok(Gathered::On(events))
    }

    fn deal(&mut self, done: &mut Done) -> io::Result<Vec<Event>> {
        let config = &self.config;
        let keyring = &mut self.keyring;
        let duties = self.dealer.duties(|bytes| keyring.fill(bytes))?;
        let talks = duties.sends.into_iter();
        done.sends
            .extend(talks.map(|(to, talk)| (to, Message::Talk(talk))));
        let orders = duties.words.into_iter().filter_map(|word| {
            let by = config.sign(|domain| chances::statement(&word, domain))?;
            Given::new(Order::Deal(word, by).encode()).ok()
        });
        Ok(orders.map(Event::given).collect())
    }

    fn poured(&self) -> Height {
        let before = |first: u64| first.checked_sub(1).map(Height::new);
        let before = self.dealer.first().and_then(before);
        before.unwrap_or(self.handed.0)
    }

    fn asks(&self, drew: BTreeSet<Drew>, height: Height) -> Option<Given> {
        if drew.is_empty() {
            return None;
        }
        self.drawing.learn(drew, self.now);
        let is_first = is_first(self.config.node(), &self.vouchers, height);
        is_first
            .then(|| Given::new(Order::Ask.encode()).ok())
            .flatten()
    }
}

/// Whether `node` is among the first `f + 1` of the members of `vouchers` to do
/// what one is to for `height`: one of them at least is honest, and others are
/// for the next.
fn is_first(node: NodeId, vouchers: &Vouchers, height: Height) -> bool {
    let tolerance = vouchers.committee().tolerance();
    let first = u64::try_from(tolerance.members())
        .ok()
        .and_then(|count| height.get().checked_rem(count))
        .and_then(|first| usize::try_from(first).ok());
    let turns = vouchers.committee().members().cycle();
    let mut first = turns
        .skip(first.unwrap_or_default())
        .take(tolerance.faults().saturating_add(1));
    first.any(|member| member == node)
}

#[cfg(test)]
mod tests {
    use super::{NodeId, is_first};
    use crate::checkpoint::Height;
    use crate::fixture::vouchers;

    #[test]
    fn one_more_than_may_be_wrong_ask_at_a_height_and_others_at_the_next() {
        let asks = |height| {
            let vouchers = vouchers();
            let members = vouchers.committee().members();
            let first = members.filter(|member| is_first(*member, &vouchers, Height::new(height)));
            first.map(NodeId::get).collect::<Vec<u64>>()
        };
        assert_eq!([4, 5, 6, 7].map(asks), [[1, 2], [2, 3], [3, 4], [1, 4]]);
    }
}
