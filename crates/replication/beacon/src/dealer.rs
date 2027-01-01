//! A member's part in the random values of its heights: it deals secrets,
//! keeps its shares of the others', shows those of a place that a height took,
//! and opens the value once enough members did ([`Draws`]).
//!
//! A height that has a value runs only with it, and all after it wait. The
//! value takes `f + 1` members' shares, and each honest member shows its own as
//! soon as it commits the height: so it comes one message after that, however
//! many members are silent. A member that lacks shares asks for them again each
//! beat, as one does that starts again and commits its last heights anew.

use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::io;
use std::path::Path;

use oleaph_consensus::NodeId;

use crate::draws::{Draws, Taken, Word};
use crate::hand::{Deal, Hand, Place, Seat, Share};
use crate::hands::Hands;
use crate::open::{Opened, Value, open};
use crate::sitting::Sitting;
use crate::talk::Talk;
use crate::tree::Root;

/// Where a member keeps its shares, in the directory of its shard.
pub const HANDS: &str = "hands";

/// How many beats an order it gave may take to be in a height before it gives
/// it again.
const PATIENCE: u8 = 4;

/// A height that waits to be applied, and for its value if it has one.
#[derive(Debug)]
struct Waiting<T> {
    height: u64,
    due: T,
    taken: Option<Taken>,
}

/// The secrets that the member dealt last.
#[derive(Debug)]
struct Own {
    batch: u64,
    root: Root,
    /// Whom each hand is for, by its seat.
    hands: Vec<Hand>,
    /// How many beats ago it gave the others theirs, if it did.
    given: Option<u8>,
}

/// What a member does for the random values of its shard, and the heights that
/// wait for theirs, each with what applies it.
#[derive(Debug)]
pub struct Dealer<T> {
    node: NodeId,
    sitting: Sitting,
    /// What the heights it committed say of the deals.
    draws: Draws,
    /// The last height it read.
    height: u64,
    hands: Hands,
    own: Option<Own>,
    /// The shares that others showed.
    shown: BTreeMap<(Root, Place), BTreeMap<Seat, Share>>,
    waiting: VecDeque<Waiting<T>>,
    /// The words it gave to be ordered, and how many beats ago.
    said: BTreeMap<Vec<u8>, u8>,
    /// For how many beats the next height has waited for its value.
    lacked: u8,
    /// The last height that waited here when the member started.
    resumes: Option<u64>,
}

/// What a member answers one that lacks shares.
#[derive(Debug)]
#[non_exhaustive]
pub enum Answer {
    /// Nothing.
    Nothing,
    /// Its own.
    Shares(Talk),
    /// That it is to take a later state: the member let its shares go, as it
    /// settled on one.
    State,
}

/// What the member is to do now.
#[derive(Debug, Default)]
#[non_exhaustive]
pub struct Duties {
    /// What it is to sign and have ordered.
    pub words: Vec<Vec<u8>>,
    /// What to send to whom.
    pub sends: Vec<(NodeId, Talk)>,
}

impl<T> Dealer<T> {
    /// That of `node`, a member of `sitting`, which goes on from `draws`, what
    /// the ledger said at `height`, and keeps its shares below `dir`.
    ///
    /// # Errors
    ///
    /// When the shares it kept cannot be read: a [`DecodeError`] when they are not
    /// what was written.
    ///
    /// [`DecodeError`]: oleaph_codec::DecodeError
    pub fn open(
        dir: &Path,
        (node, sitting): (NodeId, Sitting),
        (draws, height): (Draws, u64),
    ) -> io::Result<Self> {
        Ok(Self {
            node,
            sitting,
            draws,
            height,
            hands: Hands::open(dir.join(HANDS))?,
            own: None,
            shown: BTreeMap::new(),
            waiting: VecDeque::new(),
            said: BTreeMap::new(),
            lacked: 0,
            resumes: None,
        })
    }

    /// Goes on from `draws`, what the ledger said at `height`, as a member of
    /// `sitting`, where it moved on to a state of the others' or into another
    /// epoch: no height waits any more.
    pub fn restart(&mut self, sitting: Sitting, (draws, height): (Draws, u64)) {
        self.sitting = sitting;
        self.draws = draws;
        self.height = height;
        self.own = None;
        self.shown.clear();
        self.said.clear();
        self.clear();
    }

    /// Lets go of the heights that wait: they are none, as the epoch ended
    /// before them.
    pub fn clear(&mut self) {
        self.waiting.clear();
        self.lacked = 0;
        self.resumes = None;
    }

    /// Learns that the member started, and committed again what it had.
    pub fn starts(&mut self) {
        self.resumes = self.waiting.back().map(|last| last.height);
    }

    /// Whether the member has yet to apply what it had when it stopped.
    #[must_use]
    pub const fn is_resuming(&self) -> bool {
        self.resumes.is_some()
    }

    /// Whether the next height waited in vain for long: the others may hold no
    /// shares for it any more, and a state of theirs is the way on.
    #[must_use]
    pub const fn is_stuck(&self) -> bool {
        self.lacked >= PATIENCE
    }

    /// The first of the heights that wait here.
    #[must_use]
    pub fn first(&self) -> Option<u64> {
        self.waiting.front().map(|first| first.height)
    }

    /// How many heights wait here.
    #[must_use]
    pub fn owed(&self) -> usize {
        self.waiting.len()
    }

    /// Takes `due`, which applies `height`, the one after the last that the
    /// committee committed: it comes back by [`Dealer::take`]. `read` has the
    /// draws read the height, and says which place it takes. Returns what to
    /// show the others for its value, if it has one.
    pub fn commit(
        &mut self,
        (height, due): (u64, T),
        read: impl FnOnce(&T, &mut Draws, &Sitting) -> Option<Taken>,
    ) -> Option<Talk> {
        self.height = height;
        let taken = read(&due, &mut self.draws, &self.sitting);
        let shows = taken.as_ref().and_then(|taken| {
            for root in taken.batch().roots() {
                self.hands.used(root, height);
            }
            let mine = self.shares(&places(taken));
            for (root, place, share) in mine.clone() {
                self.keep((root, place), share);
            }
            (!mine.is_empty()).then_some(Talk::Shares(mine))
        });
        self.waiting.push_back(Waiting { height, due, taken });
        shows
    }

    /// The next height that is to be applied, once it has all it takes, with its
    /// value if it has one.
    pub fn take(&mut self) -> Option<(T, Option<Value>)> {
        let taken = self.waiting.front()?.taken.clone();
        let value = match &taken {
            None => None,
            Some(taken) => Some(self.value(taken)?),
        };
        let Waiting { height, due, .. } = self.waiting.pop_front()?;
        self.lacked = 0;
        self.resumes = self.resumes.filter(|last| height < *last);
        for at in taken.iter().flat_map(places) {
            let _spent = self.shown.remove(&at);
        }
        Some((due, value))
    }

    /// The value of `taken`, if enough members showed their shares.
    fn value(&self, taken: &Taken) -> Option<Value> {
        let tolerance = self.sitting.tolerance();
        let place = taken.place();
        let parts = taken.batch().roots().map(|root| {
            let shares = self.shown.get(&(root, place))?;
            let shares: Vec<Share> = shares.values().cloned().collect();
            Some((root, open(root, (place, tolerance), &shares)?))
        });
        let parts: Vec<(Root, Opened)> = parts.collect::<Option<_>>()?;
        Some(Value::of(place, &parts))
    }

    /// The member's own shares at each of `places`, of the deals it holds.
    fn shares(&self, places: &[(Root, Place)]) -> Vec<(Root, Place, Share)> {
        let seat = self.sitting.seat(self.node);
        let shares = places.iter().filter_map(|&(root, place)| {
            let share = self.hands.get(root)?.show(seat?, place)?;
            Some((root, place, share))
        });
        shares.collect()
    }

    fn keep(&mut self, at: (Root, Place), share: Share) {
        let _before = self
            .shown
            .entry(at)
            .or_default()
            .insert(share.seat(), share);
    }

    /// Learns what `from` sent, and returns what to answer it: shares it dealt
    /// the member, its own that it shows, or that it lacks some.
    ///
    /// # Errors
    ///
    /// When shares cannot be written down.
    pub fn heard(&mut self, from: NodeId, heard: Talk) -> io::Result<Answer> {
        match heard {
            Talk::Hand(root, hand) => self.dealt(from, (root, *hand))?,
            Talk::Shares(shares) => self.shows(from, shares),
            Talk::Unopened(places) => return Ok(self.answers(&places)),
        }
        Ok(Answer::Nothing)
    }

    /// Learns the shares that `from` shows, of deals that a value may yet be
    /// made of: each its own, or it is dropped.
    fn shows(&mut self, from: NodeId, shares: Vec<(Root, Place, Share)>) {
        let tolerance = self.sitting.tolerance();
        let Some(seat) = self.sitting.seat(from) else {
            return;
        };
        let wanted: BTreeSet<(Root, Place)> = self.wanted().into_iter().collect();
        for (root, place, share) in shares {
            let at = (root, place);
            let is_known = self.shown.get(&at).is_some_and(|by| by.contains_key(&seat));
            let is_wanted = wanted.contains(&at) || self.draws.is_ahead(root, place);
            if is_wanted
                && !is_known
                && share.seat() == seat
                && share.is_dealt(root, (place, tolerance))
            {
                self.keep(at, share);
            }
        }
    }

    /// The places that the heights waiting here took.
    fn wanted(&self) -> Vec<(Root, Place)> {
        let waiting = self.waiting.iter();
        let taken = waiting.filter_map(|waiting| waiting.taken.as_ref());
        taken.flat_map(places).collect()
    }

    /// What it answers one that lacks the shares at `places`: its own, but for
    /// those of places that no height took yet, as far as it knows.
    fn answers(&self, places: &[(Root, Place)]) -> Answer {
        let taken = places.iter().copied();
        let taken = taken.filter(|&(root, place)| !self.draws.is_ahead(root, place));
        let taken: Vec<_> = taken.take(Talk::MOST).collect();
        let shares = self.shares(&taken);
        if !shares.is_empty() {
            return Answer::Shares(Talk::Shares(shares));
        }
        let roots = self.draws.roots();
        if places.iter().all(|(root, _)| roots.contains(root)) {
            Answer::Nothing
        } else {
            Answer::State
        }
    }

    /// Learns the shares `hand` that `from` dealt the member, of the deal of
    /// `root`, if the ledger has that as its deal and they go with it.
    fn dealt(&mut self, from: NodeId, (root, hand): (Root, Hand)) -> io::Result<()> {
        let node = self.node;
        let is_due = self.draws.unheld(node).any(|dealt| dealt == (from, root));
        let tolerance = self.sitting.tolerance();
        let Some(seat) = self.sitting.seat(node) else {
            return Ok(());
        };
        if !is_due || self.hands.get(root).is_some() || !hand.is_dealt(root, (seat, tolerance)) {
            return Ok(());
        }
        self.hands.keep(root, hand)
    }

    /// What the member is to do for the next batch, now that it read all the
    /// heights it committed: it deals, with what `random` fills in, gives the
    /// others their shares of what it dealt, and says which it holds.
    ///
    /// # Errors
    ///
    /// When its shares cannot be written down.
    pub fn duties(&mut self, random: impl FnMut(&mut [u8]) -> Option<()>) -> io::Result<Duties> {
        let mut duties = Duties::default();
        if !self.draws.is_dealing() {
            return Ok(duties);
        }
        let (node, number) = (self.node, self.draws.number());
        let has_dealing = self.draws.has_dealing(node, self.height, &self.sitting);
        let has_dealt = self
            .own
            .as_ref()
            .is_some_and(|own| own.batch == number && !self.draws.is_taken(own.root, node));
        if !has_dealt && has_dealing {
            let deal = Deal::draw(self.sitting.tolerance(), random);
            self.own = deal.map(|deal| Own {
                batch: number,
                root: deal.root(),
                hands: deal.into_hands(),
                given: None,
            });
        }
        let own = self.own.as_ref().filter(|_| has_dealing);
        let deals = own.map(|own| Word::Deals(own.batch, own.root));
        let held = self.held(number)?;
        for word in deals.into_iter().chain(held).map(Word::encode) {
            if let Entry::Vacant(unsaid) = self.said.entry(word) {
                duties.words.push(unsaid.key().clone());
                let _new = unsaid.insert(0);
            }
        }
        duties.sends = self.deals();
        Ok(duties)
    }

    /// Which deals for the batch `number` it has yet to say it holds, and does:
    /// it hands itself its shares of its own.
    fn held(&mut self, number: u64) -> io::Result<Vec<Word>> {
        let node = self.node;
        let unheld: Vec<(NodeId, Root)> = self.draws.unheld(node).collect();
        let mut held = Vec::new();
        for (_dealer, root) in unheld {
            if self.hands.get(root).is_none()
                && let Some(hand) = self.own_hand(root, node)
            {
                self.hands.keep(root, hand)?;
            }
            if self.hands.get(root).is_some() {
                held.push(Word::Holds(number, root));
            }
        }
        Ok(held)
    }

    /// The hand of `member` in the deal of `root`, if that is the member's own.
    fn own_hand(&self, root: Root, member: NodeId) -> Option<Hand> {
        let own = self.own.as_ref().filter(|own| own.root == root)?;
        own.hands.get(self.sitting.place_of(member)?).cloned()
    }

    /// The shares of its last deal that the other members do not say they hold,
    /// once the ledger has that deal, and not again for a while.
    fn deals(&mut self) -> Vec<(NodeId, Talk)> {
        let node = self.node;
        let Some(own) = &self.own else {
            return Vec::new();
        };
        if own.given.is_some_and(|beats| beats < PATIENCE) {
            return Vec::new();
        }
        let lacks = |member: &NodeId| {
            let mut unheld = self.draws.unheld(*member);
            unheld.any(|dealt| dealt == (node, own.root))
        };
        let hands = self
            .sitting
            .others(node)
            .filter(lacks)
            .filter_map(|member| {
                let hand = self.own_hand(own.root, member)?;
                Some((member, Talk::Hand(own.root, Box::new(hand))))
            });
        let hands: Vec<_> = hands.collect();
        if !hands.is_empty()
            && let Some(dealt) = &mut self.own
        {
            dealt.given = Some(0);
        }
        hands
    }

    /// Has it say again what no height holds after a while, and returns what to
    /// ask the others for: the shares that the next height waits for.
    pub fn beat(&mut self) -> Option<Talk> {
        self.said.retain(|_, beats| {
            *beats = beats.saturating_add(1);
            *beats < PATIENCE
        });
        if let Some(given) = self.own.as_mut().and_then(|own| own.given.as_mut()) {
            *given = given.saturating_add(1);
        }
        if !self.waiting.is_empty() {
            self.lacked = self.lacked.saturating_add(1);
        }
        self.lacks()
    }

    /// What to ask the others for: the shares that the heights waiting here
    /// lack, if any wait.
    #[must_use]
    pub fn lacks(&self) -> Option<Talk> {
        let mut lacks = self.wanted();
        lacks.truncate(Talk::MOST);
        (!lacks.is_empty()).then_some(Talk::Unopened(lacks))
    }

    /// Lets go of the shares that no height after `saved` takes: the member
    /// starts again there, and shows a member further behind that state.
    ///
    /// # Errors
    ///
    /// When a file cannot be removed.
    pub fn saved(&mut self, saved: u64) -> io::Result<()> {
        self.hands.forget(saved, &self.draws.roots())
    }
}

/// The place that `taken` is, in each deal of its batch.
fn places(taken: &Taken) -> Vec<(Root, Place)> {
    let roots = taken.batch().roots();
    roots.map(|root| (root, taken.place())).collect()
}

#[cfg(test)]
mod tests;
