use oleaph_codec::DecodeError;
use oleaph_consensus::NodeId;
use tempfile::TempDir;

use super::{Answer, Dealer, Duties, HANDS, PATIENCE};
use crate::draws::{Draws, Word};
use crate::fixture::{dealt, node, sitting};
use crate::hand::{Place, Seat, Share};
use crate::open::Value;
use crate::talk::Talk;
use crate::tree::Root;

/// Where the member `id` sits.
fn seat_of(id: u64) -> usize {
    usize::try_from(id).unwrap().saturating_sub(1)
}

fn place(at: u16) -> Place {
    Place::new(at).unwrap()
}

/// What a height holds.
#[derive(Debug, Clone)]
enum Order {
    /// It asks for a value.
    Ask,
    /// A member says something, and signed it.
    Says(u64, Vec<u8>),
    /// Something else.
    Other,
}

fn says(by: u64, word: Word) -> Order {
    Order::Says(by, word.encode())
}

/// A member's part, in a directory of its own, whose heights are applied by
/// their number.
struct Stand {
    dir: TempDir,
    id: u64,
    dealer: Dealer<u64>,
    height: u64,
}

impl Stand {
    fn new(id: u64) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let dealer = Dealer::open(dir.path(), (node(id), sitting()), (Draws::default(), 0));
        Self {
            dir,
            id,
            dealer: dealer.unwrap(),
            height: 0,
        }
    }

    /// Commits a height with `order`, and returns what it shows of it.
    fn commit(&mut self, order: &Order) -> Option<Talk> {
        self.height = self.height.saturating_add(1);
        let due = (self.height, self.height);
        self.dealer.commit(due, |height, draws, sitting| {
            draws.sits(sitting);
            if let Order::Says(by, word) = order {
                draws.hear((node(*by), word), sitting, || true);
            }
            matches!(order, Order::Ask)
                .then(|| draws.take(*height))
                .flatten()
        })
    }

    /// Commits a height with each of `orders`, which all run at once.
    fn runs(&mut self, orders: &[Order]) {
        for order in orders {
            assert!(self.commit(order).is_none());
            assert_eq!(self.dealer.take(), Some((self.height, None)));
        }
    }

    /// What it is to do, with random bytes that go on from `state`.
    fn duties_from(&mut self, mut state: u8) -> Duties {
        let random = |bytes: &mut [u8]| {
            state = state.wrapping_add(1);
            bytes.fill(state);
            Some(())
        };
        self.dealer.duties(random).unwrap()
    }

    fn duties(&mut self) -> Duties {
        self.duties_from(0)
    }

    /// Takes the hands that members 1 and 2 dealt it, and has the ledger say
    /// that enough members hold theirs.
    fn dealt(&mut self) {
        self.runs(&[Order::Ask]);
        let seat = seat_of(self.id);
        for by in [1, 2] {
            let (root, hands) = dealt(by);
            self.runs(&[says(by, Word::Deals(0, root))]);
            self.hears(by, Talk::Hand(root, Box::new(hands[seat].clone())));
        }
        for by in [1, 2] {
            let root = dealt(by).0;
            let holds = [1, 2, 3].map(|holder| says(holder, Word::Holds(0, root)));
            self.runs(&holds);
        }
    }

    /// Learns what `from` says, to which there is no answer.
    fn hears(&mut self, from: u64, talk: Talk) {
        let answer = self.dealer.heard(node(from), talk).unwrap();
        assert!(matches!(answer, Answer::Nothing));
    }

    /// What it answers one that lacks the shares at `places`.
    fn answers(&mut self, places: &[(Root, Place)]) -> Answer {
        let lacks = Talk::Unopened(places.to_vec());
        self.dealer.heard(node(3), lacks).unwrap()
    }

    /// The shares that member `by` shows at `place`.
    fn shown(by: u64, at: u16) -> Vec<(Root, Place, Share)> {
        let seat = seat_of(by);
        let each = [1, 2].map(|dealer| {
            let (root, hands) = dealt(dealer);
            let share = hands[seat].show(Seat::new(seat).unwrap(), place(at));
            (root, place(at), share.unwrap())
        });
        each.to_vec()
    }

    /// The files that hold its shares.
    fn files(&self) -> usize {
        let files = std::fs::read_dir(self.dir.path().join(HANDS));
        files.map_or(0, Iterator::count)
    }
}

fn roots() -> [Root; 2] {
    [1, 2].map(|by| dealt(by).0)
}

#[test]
fn a_member_deals_once_and_gives_its_hands_when_the_ledger_has_the_deal() {
    let mut stand = Stand::new(1);
    assert!(stand.duties().words.is_empty(), "nothing asked");
    stand.runs(&[Order::Ask]);
    let first = stand.duties();
    assert_eq!((first.words.len(), first.sends.len()), (1, 0));
    let word = Order::Says(1, first.words[0].clone());
    let again = stand.duties();
    assert_eq!((again.words.len(), again.sends.len()), (0, 0));
    stand.runs(&[word]);
    let next = stand.duties();
    assert_eq!(next.words.len(), 1, "it holds its own");
    let to: Vec<NodeId> = next.sends.iter().map(|(to, _)| *to).collect();
    assert_eq!(to, [2, 3, 4].map(node));
    for _ in 0..PATIENCE {
        let soon = stand.duties();
        let said = (soon.words.len(), soon.sends.len());
        assert_eq!(said, (0, 0), "not soon again");
        assert!(stand.dealer.beat().is_none());
    }
    let late = stand.duties();
    assert_eq!((late.words.len(), late.sends.len()), (1, 3));
}

#[test]
fn a_member_whose_deal_another_took_for_its_own_deals_another() {
    let mut stand = Stand::new(1);
    stand.runs(&[Order::Ask]);
    let first = stand.duties();
    let word = first.words[0].clone();
    stand.runs(&[Order::Says(2, word.clone())]);
    let next = stand.duties_from(100);
    let other = next.words[0].clone();
    assert_ne!(other, word);
    assert_eq!(next.words.len(), 1, "nor does it say that it holds that");
    assert!(
        next.sends.is_empty(),
        "nobody is given what another says is its own"
    );
}

#[test]
fn a_height_waits_for_one_more_share_than_may_be_wrong_and_those_after_it_too() {
    let mut stand = Stand::new(1);
    stand.dealt();
    let Some(Talk::Shares(own)) = stand.commit(&Order::Ask) else {
        panic!("it shows its shares");
    };
    assert_eq!(own, Stand::shown(1, 0));
    assert!(stand.commit(&Order::Other).is_none());
    assert_eq!(stand.dealer.owed(), 2);
    assert!(stand.dealer.take().is_none());
    // Neither another's shares, nor those of a place that is not next to them.
    stand.hears(3, Talk::Shares(Stand::shown(2, 0)));
    stand.hears(9, Talk::Shares(Stand::shown(2, 0)));
    let mut wrong = Stand::shown(2, 1);
    for (_, at, _) in &mut wrong {
        *at = place(0);
    }
    stand.hears(2, Talk::Shares(wrong));
    assert!(stand.dealer.take().is_none());
    stand.hears(2, Talk::Shares(Stand::shown(2, 0)));
    let value = stand.dealer.take().unwrap().1;
    let value: Value = value.unwrap();
    assert_eq!(stand.dealer.take().unwrap().1, None);
    assert_eq!(stand.dealer.owed(), 0);
    // Any others make the same.
    let mut other = Stand::new(4);
    other.dealt();
    other.hears(3, Talk::Shares(Stand::shown(3, 0)));
    let _shown = other.commit(&Order::Ask);
    let found = other.dealer.take().unwrap().1;
    assert_eq!(found, Some(value), "with shares that came before");
}

#[test]
fn a_member_shows_no_share_of_a_place_that_no_height_took() {
    let mut stand = Stand::new(1);
    stand.dealt();
    let asked = roots().map(|root| (root, place(0)));
    assert!(matches!(stand.answers(&asked), Answer::Nothing));
    let _shown = stand.commit(&Order::Ask);
    let Answer::Shares(Talk::Shares(shares)) = stand.answers(&asked) else {
        panic!("it shows them now");
    };
    assert_eq!(shares, Stand::shown(1, 0));
    let next = roots().map(|root| (root, place(1)));
    assert!(matches!(stand.answers(&next), Answer::Nothing));
    let unknown = [(dealt(9).0, place(0))];
    assert!(matches!(stand.answers(&unknown), Answer::State));
}

#[test]
fn a_member_keeps_only_hands_that_go_with_a_deal_of_the_ledger() {
    let mut stand = Stand::new(1);
    let (root, hands) = dealt(1);
    let mine = |of: &mut Stand, from, at: usize| {
        of.hears(from, Talk::Hand(root, Box::new(hands[at].clone())));
        of.files()
    };
    assert_eq!(mine(&mut stand, 1, 0), 0, "no such deal");
    stand.runs(&[Order::Ask, says(1, Word::Deals(0, root))]);
    assert_eq!(mine(&mut stand, 2, 0), 0, "not of its dealer");
    assert_eq!(mine(&mut stand, 1, 1), 0, "another's");
    assert_eq!(mine(&mut stand, 1, 0), 1);
}

#[test]
fn a_member_that_starts_again_has_its_hands_and_lets_go_of_used_ones() {
    let mut stand = Stand::new(1);
    stand.dealt();
    let known = stand.dealer.draws.clone();
    assert_eq!(stand.files(), 2);
    let open = |draws: &Draws| {
        let at = (draws.clone(), 0);
        Dealer::<u64>::open(stand.dir.path(), (node(1), sitting()), at)
    };
    let again = open(&known).unwrap();
    assert!(roots().iter().all(|root| again.hands.get(*root).is_some()));
    // One that goes on from before the deals reads them again.
    std::fs::write(stand.dir.path().join(HANDS).join("half"), [1]).unwrap();
    let early = open(&Draws::default()).unwrap();
    assert!(roots().iter().all(|root| early.hands.get(*root).is_some()));
    assert_eq!(stand.files(), 2, "what is no hand is gone");
    let hand = std::fs::read_dir(stand.dir.path().join(HANDS))
        .unwrap()
        .next();
    let hand = hand.unwrap().unwrap().path();
    let written = std::fs::read(&hand).unwrap();
    std::fs::write(&hand, &written[1..]).unwrap();
    let error = open(&known).unwrap_err().downcast::<DecodeError>().unwrap();
    assert_eq!(error, DecodeError::Checksum, "its disk lost a part");
    std::fs::write(&hand, written).unwrap();
    for _ in 0..Place::COUNT {
        let _shown = stand.commit(&Order::Ask);
    }
    let last = stand.height;
    stand.dealer.saved(last - 1).unwrap();
    assert_eq!(stand.files(), 2, "it may commit the last again");
    stand.dealer.saved(last).unwrap();
    assert_eq!(stand.files(), 0);
}

#[test]
fn a_height_that_waits_long_has_the_member_take_a_state() {
    let mut stand = Stand::new(1);
    stand.dealt();
    assert!(stand.dealer.beat().is_none());
    let _shown = stand.commit(&Order::Ask);
    stand.dealer.starts();
    assert!(stand.dealer.is_resuming());
    for _ in 0..PATIENCE {
        assert!(!stand.dealer.is_stuck());
        let Some(Talk::Unopened(lacks)) = stand.dealer.beat() else {
            panic!("it asks");
        };
        assert_eq!(lacks, roots().map(|root| (root, place(0))));
    }
    assert!(stand.dealer.is_stuck());
    stand.hears(2, Talk::Shares(Stand::shown(2, 0)));
    assert!(stand.dealer.take().is_some());
    assert!(!stand.dealer.is_stuck());
    assert!(!stand.dealer.is_resuming());
}

#[test]
fn a_member_deals_once_for_a_batch_whatever_it_draws() {
    let mut stand = Stand::new(1);
    stand.runs(&[Order::Ask]);
    let word = stand.duties().words[0].clone();
    assert!(stand.duties_from(100).words.is_empty(), "not yet ordered");
    stand.runs(&[Order::Says(1, word)]);
    let held = stand.duties_from(50).words;
    assert_eq!(held.len(), 1, "that it holds its own, and no other deal");
}

#[test]
fn a_share_that_came_stays_whatever_its_member_shows_next() {
    let mut stand = Stand::new(1);
    stand.dealt();
    let _shown = stand.commit(&Order::Ask);
    stand.hears(2, Talk::Shares(Stand::shown(2, 0)));
    let mut wrong = Stand::shown(2, 1);
    for (_, at, _) in &mut wrong {
        *at = place(0);
    }
    stand.hears(2, Talk::Shares(wrong));
    assert!(stand.dealer.take().is_some());
}

#[test]
fn a_member_resumes_until_all_that_waited_when_it_started_ran() {
    let mut stand = Stand::new(1);
    assert!(stand.commit(&Order::Other).is_none());
    assert!(stand.commit(&Order::Other).is_none());
    stand.dealer.starts();
    assert!(stand.commit(&Order::Other).is_none());
    for (height, resumes) in [(1, true), (2, false), (3, false)] {
        assert_eq!(stand.dealer.first(), Some(height));
        assert_eq!(stand.dealer.take(), Some((height, None)));
        assert_eq!(stand.dealer.is_resuming(), resumes, "after {height}");
    }
    assert_eq!(stand.dealer.first(), None);
}

#[test]
fn a_member_that_moves_on_lets_go_of_what_waited_and_of_its_deal() {
    let mut stand = Stand::new(1);
    stand.runs(&[Order::Ask]);
    let word = stand.duties().words[0].clone();
    let _none = stand.commit(&Order::Other);
    stand.dealer.starts();
    for _ in 0..PATIENCE {
        let _lacks = stand.dealer.beat();
    }
    stand.dealer.restart(sitting(), (Draws::default(), 0));
    assert_eq!((stand.dealer.owed(), stand.dealer.first()), (0, None));
    assert!(!stand.dealer.is_resuming() && !stand.dealer.is_stuck());
    assert!(stand.duties().words.is_empty(), "nothing asked there");
    stand.height = 0;
    stand.runs(&[Order::Ask]);
    let words = stand.duties_from(100).words;
    assert_eq!(words.len(), 1, "it deals anew");
    assert_ne!(words[0], word);
}

#[test]
fn heights_that_the_epoch_ended_before_wait_no_more() {
    let mut stand = Stand::new(1);
    stand.dealt();
    let _shown = stand.commit(&Order::Ask);
    stand.dealer.starts();
    for _ in 0..PATIENCE {
        let _lacks = stand.dealer.beat();
    }
    stand.dealer.clear();
    assert!(!stand.dealer.is_resuming() && !stand.dealer.is_stuck());
    assert_eq!(stand.dealer.owed(), 0);
    assert!(stand.dealer.beat().is_none());
}
