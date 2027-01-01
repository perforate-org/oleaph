//! Images by their chunks, and the transfer that carries them.

use std::collections::BTreeMap;
use std::io;

use oleaph_consensus::NodeId;
use proptest::prelude::*;

use super::assembly::{ASK_AGAIN, Assembled, Assembly, Offered, SPAN_AGAIN};
use super::held::LOT;
use super::sources::Sources;
use super::{
    CHUNKS, Chunk, Footprint, Hash, Held, Image, Mark, Next, Rest, Span, Stage, Transfer, hash,
};
use crate::log::Base;
use crate::position::{Index, Position, Term, Time};

const LEADER: NodeId = NodeId::new(1);

const NOW: Time = Time::from_millis(1000);

/// The most bytes in a chunk of [`Keys`]: four keys.
const MOST: usize = 8;

fn base(index: u64) -> Base {
    Base::new(Position::new(Index::new(index), Term::new(1)), None)
}

/// A machine's state of one-byte keys and values, in chunks that end after a
/// key that three divides, or after four keys.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Keys {
    pairs: BTreeMap<u8, u8>,
    /// Where it parts itself.
    parts: Vec<u8>,
    /// The keys up to this one stay as another image comes in over them.
    stays: u8,
}

impl Keys {
    fn new(keys: impl IntoIterator<Item = (u8, u8)>, parts: &[u8]) -> Self {
        Self {
            pairs: keys.into_iter().collect(),
            parts: parts.to_vec(),
            stays: u8::MAX,
        }
    }

    fn within(&self, span: &Span) -> BTreeMap<u8, u8> {
        let past = |mark: Option<&Mark>, or| {
            mark.and_then(|m| m.as_bytes().first().copied())
                .map_or(or, u16::from)
        };
        // Keys are one more than their mark's byte, so that zero is a key.
        let after = match span.after() {
            start if *start == Mark::START => 0,
            after => past(Some(after), 0).saturating_add(1),
        };
        let until = past(span.until(), 255);
        let keys = self.pairs.iter().map(|(key, value)| (*key, *value));
        keys.filter(|(key, _)| (after..=until).contains(&u16::from(*key)))
            .collect()
    }
}

fn mark(key: u8) -> Mark {
    Mark::new(vec![key])
}

impl Image for Keys {
    fn footprint(&self) -> Footprint {
        Footprint::NONE
    }

    fn size(&self) -> u64 {
        u64::try_from(self.pairs.len().saturating_mul(2)).unwrap()
    }

    fn first(&self, span: &Span) -> io::Result<Option<Chunk>> {
        let mut bytes = Vec::new();
        let mut end = None;
        for (key, value) in self.within(span) {
            bytes.extend([key, value]);
            end = Some(key);
            if key % 3 == 0 || bytes.len() == MOST {
                break;
            }
        }
        Ok(end.map(|end| Chunk::new(mark(end), bytes)))
    }

    fn parts(&self, count: usize) -> io::Result<Vec<Mark>> {
        Ok(self.parts.iter().copied().map(mark).take(count).collect())
    }
}

impl Stage for Keys {
    fn begin(&mut self, _size: u64) -> io::Result<Mark> {
        let stays = self.stays;
        self.pairs.retain(|key, _| *key <= stays);
        Ok(mark(stays))
    }

    fn put(&mut self, after: &Mark, chunk: &Chunk) -> io::Result<()> {
        self.clear(&Span::new(after.clone(), Some(chunk.end().clone())))?;
        for pair in chunk.bytes().chunks(2) {
            let _before = self.pairs.insert(pair[0], pair[1]);
        }
        Ok(())
    }

    fn clear(&mut self, span: &Span) -> io::Result<()> {
        for key in self.within(span).into_keys() {
            let _gone = self.pairs.remove(&key);
        }
        Ok(())
    }

    fn first(&self, span: &Span) -> io::Result<Option<Chunk>> {
        Image::first(self, span)
    }

    fn discard(self) -> io::Result<()> {
        Ok(())
    }
}

fn held(index: u64, image: Keys) -> Held<Keys> {
    Held::new(base(index), image)
}

fn offer<I: Image>(held: &Held<I>) -> Offered {
    let Transfer::Offer {
        term, base, parts, ..
    } = held.offer(Term::new(1)).unwrap()
    else {
        panic!("an offer")
    };
    Offered::new(
        (term, base, Footprint::NONE),
        0,
        parts,
        Sources::new(LEADER, []),
    )
}

fn asks<S>(assembled: Assembled<S>) -> Vec<Transfer> {
    match assembled {
        Assembled::Asks(asks) => asks.into_iter().map(|(_, ask)| ask).collect(),
        Assembled::Whole { .. } => panic!("the image is whole"),
    }
}

/// What the leader answers `want` with.
fn answer<I: Image>(leader: &Held<I>, want: Transfer) -> Vec<Transfer> {
    let Transfer::Want {
        term, span, holds, ..
    } = want
    else {
        panic!("a want")
    };
    leader.chunks(term, span, &holds).unwrap()
}

fn hand(
    assembly: &mut Assembly<Keys>,
    chunk: Transfer,
    own: Option<&Held<Keys>>,
    now: Time,
) -> Assembled<Keys> {
    let Transfer::Chunk {
        at, after, next, ..
    } = chunk
    else {
        panic!("a chunk")
    };
    assembly
        .chunk((LEADER, at), (&after, &next), own, now)
        .unwrap()
}

/// Carries `leader`'s image to the replica, whose own is `own`, from the
/// offer on. Returns what it holds then, and the chunks sent in full.
fn carry(
    assembly: &mut Assembly<Keys>,
    leader: &Held<Keys>,
    own: Option<&Held<Keys>>,
) -> (Keys, usize) {
    let offered = assembly.offered(offer(leader), own, || Ok(Keys::new([], &[])), NOW);
    fetch(assembly, leader, own, asks(offered.unwrap()))
}

/// Has the replica fetch the rest of `leader`'s image, from `wants` on, as
/// [`carry`] does.
fn fetch(
    assembly: &mut Assembly<Keys>,
    leader: &Held<Keys>,
    own: Option<&Held<Keys>>,
    mut wants: Vec<Transfer>,
) -> (Keys, usize) {
    let mut sent = 0_usize;
    loop {
        for chunk in answer(leader, wants.remove(0)) {
            if let Transfer::Chunk {
                next: Next::Chunk(..),
                ..
            } = &chunk
            {
                sent = sent.saturating_add(1);
            }
            match hand(assembly, chunk, own, NOW) {
                Assembled::Asks(asks) => wants.extend(asks.into_iter().map(|(_, ask)| ask)),
                Assembled::Whole { stage, .. } => return (stage, sent),
            }
        }
    }
}

fn some(keys: std::ops::Range<u8>, value: u8) -> impl Iterator<Item = (u8, u8)> {
    keys.map(move |key| (key, value))
}

#[test]
fn a_replica_fetches_only_the_chunks_it_does_not_hold() {
    let mut keys: BTreeMap<u8, u8> = some(0..40, 1).collect();
    let own = held(5, Keys::new(keys.clone(), &[]));
    let _before = keys.insert(20, 2);
    let leader = held(9, Keys::new(keys.clone(), &[12, 30]));
    let (stage, sent) = carry(&mut Assembly::default(), &leader, Some(&own));
    assert_eq!(stage.pairs, keys);
    assert_eq!(sent, 1, "the chunk that changed");
}

/// It names the next few that it holds itself each time it asks.
#[test]
fn a_replica_names_the_chunks_of_its_own_image_that_come_next() {
    let keys = Keys::new(some(0..40, 1), &[]);
    let (own, leader) = (held(5, keys.clone()), held(9, keys.clone()));
    let mut assembly = Assembly::default();
    let begun = assembly.offered(offer(&leader), Some(&own), || Ok(Keys::new([], &[])), NOW);
    let mut wants = asks(begun.unwrap());
    let mut asked = 0;
    while let Some(want) = wants.pop() {
        let Transfer::Want { span, holds, .. } = &want else {
            panic!("a want")
        };
        let (mut after, mut next) = (span.after().clone(), Vec::new());
        while next.len() < 4
            && let Some(chunk) = Image::first(&keys, &Span::new(after, None)).unwrap()
        {
            next.push(hash(chunk.bytes()));
            after = chunk.end().clone();
        }
        assert_eq!(holds, &next, "after {asked} wants");
        asked += 1;
        for chunk in answer(&leader, want) {
            match hand(&mut assembly, chunk, Some(&own), NOW) {
                Assembled::Asks(more) => wants.extend(more.into_iter().map(|(_, ask)| ask)),
                Assembled::Whole { stage, .. } => {
                    assert_eq!(stage.pairs, keys.pairs);
                    assert!(asked > 2);
                    return;
                }
            }
        }
    }
    panic!("it never gets whole");
}

#[test]
fn an_empty_image_is_whole_at_once() {
    let leader = held(9, Keys::default());
    let (stage, sent) = carry(&mut Assembly::default(), &leader, None);
    assert_eq!((stage.pairs.len(), sent), (0, 0));
}

#[test]
fn the_first_chunk_comes_alone_and_then_every_span_at_once() {
    let leader = held(9, Keys::new(some(0..40, 1), &[12, 30]));
    let mut assembly = Assembly::default();
    let offered = assembly.offered(
        offer(&leader),
        None::<&Held<Keys>>,
        || Ok(Keys::default()),
        NOW,
    );
    let mut wants = asks(offered.unwrap());
    let [Transfer::Want { span, .. }] = wants.as_slice() else {
        panic!("one: {wants:?}")
    };
    assert_eq!(*span, Span::new(Mark::START, Some(mark(12))));
    let first = answer(&leader, wants.remove(0)).remove(0);
    let others = asks(hand(&mut assembly, first, None, NOW));
    let after: Vec<_> = others
        .iter()
        .map(|want| match want {
            Transfer::Want { span: asked, .. } => asked.clone(),
            Transfer::Offer { .. }
            | Transfer::Chunk { .. }
            | Transfer::Take { .. }
            | Transfer::Free { .. }
            | Transfer::Lacks { .. } => panic!("a want"),
        })
        .collect();
    let spans = vec![
        Span::new(mark(12), Some(mark(30))),
        Span::new(mark(30), None),
    ];
    assert_eq!(after, spans);
}

#[test]
fn the_same_offer_asks_again_only_after_a_while() {
    let leader = held(9, Keys::new(some(0..40, 1), &[12, 30]));
    let none = None::<&Held<Keys>>;
    let mut assembly = Assembly::default();
    let offered = assembly.offered(offer(&leader), none, || Ok(Keys::default()), NOW);
    let first = answer(&leader, asks(offered.unwrap()).remove(0)).remove(0);
    assert_eq!(asks(hand(&mut assembly, first, none, NOW)).len(), 2);
    let mut again = |now| {
        let again = assembly.offered(offer(&leader), none, || panic!("no new stage"), now);
        asks(again.unwrap()).len()
    };
    assert_eq!(
        again(NOW.after(ASK_AGAIN - 1)),
        0,
        "they may be on their way"
    );
    let later = NOW.after(ASK_AGAIN);
    assert_eq!(again(later), 3, "nothing came");
    assert_eq!(again(later.after(1)), 0, "the wait starts again");
}

#[test]
fn a_span_that_stays_away_is_asked_for_again_while_others_come() {
    let leader = held(9, Keys::new(some(0..40, 1), &[12]));
    let none = None::<&Held<Keys>>;
    let mut assembly = Assembly::default();
    let offered = assembly.offered(offer(&leader), none, || Ok(Keys::default()), NOW);
    let mut chunks = answer(&leader, asks(offered.unwrap()).remove(0)).into_iter();
    let _asks = asks(hand(&mut assembly, chunks.next().unwrap(), none, NOW));
    let soon = NOW.after(SPAN_AGAIN - 1);
    assert_eq!(
        asks(hand(&mut assembly, chunks.next().unwrap(), none, soon)).len(),
        0,
        "it may come yet"
    );
    let late = NOW.after(SPAN_AGAIN);
    let again = asks(hand(&mut assembly, chunks.next().unwrap(), none, late));
    let [Transfer::Want { span, .. }] = again.as_slice() else {
        panic!("one: {again:?}")
    };
    assert_eq!(*span.after(), mark(12));
}

#[test]
fn what_the_replica_does_not_have_drops_the_image_and_the_next_offer_starts_it() {
    let leader = held(9, Keys::new(some(0..40, 1), &[]));
    let none = None::<&Held<Keys>>;
    let mut assembly = Assembly::default();
    let mut begin = || {
        let offered = assembly.offered(offer(&leader), none, || Ok(Keys::default()), NOW);
        assert_eq!(asks(offered.unwrap()).len(), 1, "from the start");
        let stray = Next::Known(mark(0), [7; 32], Rest::Comes);
        let at = base(9).last();
        let taken = assembly.chunk((LEADER, at), (&Mark::START, &stray), none, NOW);
        assert!(asks(taken.unwrap()).is_empty());
    };
    begin();
    begin();
}

#[test]
fn a_chunk_that_ends_outside_its_span_drops_the_image() {
    let leader = held(9, Keys::new(some(0..40, 1), &[12]));
    let none = None::<&Held<Keys>>;
    for end in [Mark::START, mark(13)] {
        let mut assembly = Assembly::default();
        let _asks = assembly.offered(offer(&leader), none, || Ok(Keys::default()), NOW);
        let next = Next::Chunk(Chunk::new(end, vec![1, 1]), Rest::Comes);
        let at = base(9).last();
        let taken = assembly.chunk((LEADER, at), (&Mark::START, &next), none, NOW);
        assert!(asks(taken.unwrap()).is_empty());
        let first = answer(&leader, want(Vec::new())).remove(0);
        let late = hand(&mut assembly, first, none, NOW);
        assert!(asks(late).is_empty(), "nothing is on its way in");
    }
}

/// A stage whose disk fails.
struct Failing;

impl Stage for Failing {
    fn begin(&mut self, _size: u64) -> io::Result<Mark> {
        Err(io::Error::other("the disk fails"))
    }

    fn put(&mut self, _after: &Mark, _chunk: &Chunk) -> io::Result<()> {
        Err(io::Error::other("the disk fails"))
    }

    fn clear(&mut self, _span: &Span) -> io::Result<()> {
        Err(io::Error::other("the disk fails"))
    }

    fn first(&self, _span: &Span) -> io::Result<Option<Chunk>> {
        Err(io::Error::other("the disk fails"))
    }

    fn discard(self) -> io::Result<()> {
        Err(io::Error::other("the disk fails"))
    }
}

#[test]
fn a_replica_that_started_again_fetches_only_what_its_stage_lacks() {
    let keys: BTreeMap<u8, u8> = some(0..120, 1).collect();
    let leader = held(9, Keys::new(keys.clone(), &[3, 30, 60, 90]));
    let there = some(0..50, 1)
        .chain(some(64..80, 2))
        .chain(some(90..120, 1));
    let none = None::<&Held<Keys>>;
    let chunks = |of: &BTreeMap<u8, u8>| of.keys().filter(|key| **key % 3 == 0).count();
    let mut assembly = Assembly::default();
    let came_with = || Ok(Keys::new(there, &[]));
    let first = assembly.offered(offer(&leader), none, came_with, NOW);
    let mut way = asks(first.unwrap());
    let mut sent = 0;
    while !way.is_empty() {
        let transfer = way.remove(0);
        if let Transfer::Want { .. } = transfer {
            way.extend(answer(&leader, transfer));
            continue;
        }
        if let Transfer::Chunk {
            next: Next::Chunk(..),
            ..
        } = transfer
        {
            sent += 1;
        }
        match hand(&mut assembly, transfer, none, NOW) {
            Assembled::Asks(asks) => way.extend(asks.into_iter().map(|(_, ask)| ask)),
            Assembled::Whole { stage, .. } => {
                assert_eq!(stage.pairs, keys);
                let all = chunks(&keys);
                assert!((13..=18).contains(&sent), "{sent} of {all}");
                return;
            }
        }
    }
    panic!("it never gets whole");
}

#[test]
fn what_a_member_lacks_of_this_image_is_asked_of_another() {
    let leader = held(9, Keys::new(some(0..10, 1), &[4]));
    let none = None::<&Held<Keys>>;
    let mut assembly = Assembly::default();
    let other = NodeId::new(2);
    let Transfer::Offer {
        term, base, parts, ..
    } = leader.offer(Term::new(1)).unwrap()
    else {
        panic!("an offer")
    };
    let at = base.last();
    let sources = Sources::new(LEADER, [other]);
    let offered = Offered::new((term, base, Footprint::NONE), 0, parts, sources);
    let begun = assembly.offered(offered, none, || Ok(Keys::new([], &[])), NOW);
    let head = answer(&leader, asks(begun.unwrap()).remove(0)).remove(0);
    let Assembled::Asks(spans) = hand(&mut assembly, head, none, NOW) else {
        panic!("more is to come")
    };
    assert_eq!(spans.len(), 1);
    assert_eq!(spans[0].0, other, "the leader sends the other span");
    let older = Position::new(Index::new(8), Term::new(1));
    let strays = assembly.lacks(other, older, none, NOW);
    assert!(asks(strays.unwrap()).is_empty(), "an image before");
    let Assembled::Asks(again) = assembly.lacks(other, at, none, NOW).unwrap() else {
        panic!("more is to come")
    };
    let span_of = |want: &Transfer| {
        let Transfer::Want { span, .. } = want else {
            panic!("a want")
        };
        span.clone()
    };
    assert_eq!(again.len(), 1);
    assert_eq!(again[0].0, LEADER);
    assert_eq!(span_of(&again[0].1), span_of(&spans[0].1), "what it lacks");
}

#[test]
fn an_image_that_the_replica_went_past_is_let_go() {
    let leader = held(9, Keys::new(some(0..4, 1), &[]));
    let mut assembly = Assembly::default();
    let offered = assembly.offered(offer(&leader), None::<&Held<Keys>>, || Ok(Failing), NOW);
    let _asks = asks(offered.unwrap());
    assembly.overtaken(Index::new(8)).unwrap();
    assert!(assembly.overtaken(Index::new(9)).is_err(), "it discards it");
    assembly.overtaken(Index::new(9)).unwrap();
}

#[test]
fn a_stage_that_fails_drops_the_image() {
    let leader = held(9, Keys::new(some(0..4, 1), &[]));
    let none = None::<&Held<Keys>>;
    let mut assembly = Assembly::default();
    let offered = assembly.offered(offer(&leader), none, || Ok(Failing), NOW);
    let chunk = answer(&leader, asks(offered.unwrap()).remove(0)).remove(0);
    let Transfer::Chunk {
        at, after, next, ..
    } = chunk
    else {
        panic!("a chunk")
    };
    let failed = assembly.chunk((LEADER, at), (&after, &next), none, NOW);
    assert!(failed.is_err());
    let after = assembly.chunk((LEADER, at), (&after, &next), none, NOW);
    assert!(asks(after.unwrap()).is_empty(), "nothing is on its way in");
}

#[test]
fn a_newer_image_comes_in_over_what_is_there_and_an_older_one_does_not() {
    let mut keys: BTreeMap<u8, u8> = some(0..40, 1).collect();
    let first = held(9, Keys::new(keys.clone(), &[]));
    let none = None::<&Held<Keys>>;
    let mut assembly = Assembly::default();
    let offered = assembly.offered(offer(&first), none, || Ok(Keys::new([], &[])), NOW);
    let some_of_it = answer(&first, asks(offered.unwrap()).remove(0));
    for chunk in some_of_it.into_iter().take(6) {
        let _asks = asks(hand(&mut assembly, chunk, none, NOW));
    }
    let _gone = keys.remove(&3);
    let _before = keys.insert(39, 2);
    let second = held(10, Keys::new(keys.clone(), &[]));
    let (stage, sent) = carry(&mut assembly, &second, none);
    assert_eq!(stage.pairs, keys);
    let chunks = answer(&second, want(Vec::new())).len();
    assert!(sent > 0 && sent < chunks, "{sent} of {chunks}");

    let newer = assembly.offered(offer(&second), none, || Ok(Keys::default()), NOW);
    let _asks = asks(newer.unwrap());
    let mut stages = 0;
    let older = assembly.offered(
        offer(&first),
        none,
        || {
            stages += 1;
            Ok(Keys::default())
        },
        NOW,
    );
    assert_eq!((asks(older.unwrap()).len(), stages), (1, 1));
}

/// A chunk of one image, of which the next took some away as it parted there, is
/// whole again in the one after that.
#[test]
fn a_chunk_that_another_image_cut_into_is_fetched_again() {
    let keys: BTreeMap<u8, u8> = some(1..10, 1).collect();
    let none = None::<&Held<Keys>>;
    let mut assembly = Assembly::default();
    for (index, parts) in [(8, &[][..]), (9, &[1][..])] {
        let image = held(index, Keys::new(keys.clone(), parts));
        let offered = assembly.offered(offer(&image), none, || Ok(Keys::new([], &[])), NOW);
        let first = answer(&image, asks(offered.unwrap()).remove(0)).remove(0);
        let _asks = asks(hand(&mut assembly, first, none, NOW));
        // The rest is lost, and asked for again.
        let later = NOW.after(ASK_AGAIN);
        let again = assembly.offered(offer(&image), none, || panic!("it has a stage"), later);
        assert_eq!(asks(again.unwrap()).len(), 1);
    }
    let last = held(10, Keys::new(keys.clone(), &[]));
    let (stage, _) = carry(&mut assembly, &last, none);
    assert_eq!(stage.pairs, keys);
}

/// To name what a stage came with takes nothing from the chunks that were put
/// in since, where the two overlap.
#[test]
fn a_chunk_that_another_overlaps_is_still_whole() {
    let keys = [3, 16, 19, 20, 22, 23, 24, 27, 30].map(|key| (key, 1));
    let mut keys = BTreeMap::from(keys);
    let none = None::<&Held<Keys>>;
    let mut assembly = Assembly::default();
    let first = held(8, Keys::new(keys.clone(), &[18]));
    let left = || Ok(Keys::new([(16, 1)], &[]));
    let offered = assembly.offered(offer(&first), none, left, NOW);
    let head = answer(&first, asks(offered.unwrap()).remove(0)).remove(0);
    let second_span = asks(hand(&mut assembly, head, none, NOW)).remove(0);
    // All but 30, for it not to be whole.
    for chunk in answer(&first, second_span).into_iter().take(3) {
        let _asks = asks(hand(&mut assembly, chunk, none, NOW));
    }
    let _none = keys.insert(18, 1);
    let second = held(9, Keys::new(keys.clone(), &[]));
    let newer = assembly.offered(offer(&second), none, left, NOW);
    let known = answer(&second, asks(newer.unwrap()).remove(0)).remove(0);
    let _asks = asks(hand(&mut assembly, known, none, NOW));
    // It names what the stage has as it asks again.
    let again = assembly.offered(offer(&second), none, left, NOW.after(ASK_AGAIN));
    let (stage, sent) = fetch(&mut assembly, &second, none, asks(again.unwrap()));
    assert_eq!(stage.pairs, keys);
    assert_eq!(sent, 2, "what goes up to 18, and 30");
}

/// Marks that leave nothing between them part no span off.
#[test]
fn marks_that_are_the_same_part_an_image_once() {
    let leader = held(9, Keys::new(some(0..10, 1), &[4, 4]));
    let mut assembly = Assembly::default();
    let offered = assembly.offered(
        offer(&leader),
        None::<&Held<Keys>>,
        || Ok(Keys::new([], &[])),
        NOW,
    );
    let head = answer(&leader, asks(offered.unwrap()).remove(0)).remove(0);
    let others = asks(hand(&mut assembly, head, None, NOW));
    assert_eq!(others.len(), 1, "one other span: {others:?}");
}

/// A new leader that took the image too offers it: what is asked of the one
/// before is asked of this one, in its term.
#[test]
fn an_image_goes_on_from_the_next_leader() {
    let leader = held(9, Keys::new(some(0..10, 1), &[]));
    let none = None::<&Held<Keys>>;
    let mut assembly = Assembly::default();
    let next = NodeId::new(2);
    let by = |node, term| {
        let Transfer::Offer { base, parts, .. } = leader.offer(term).unwrap() else {
            panic!("an offer")
        };
        Offered::new(
            (term, base, Footprint::NONE),
            0,
            parts,
            Sources::new(node, []),
        )
    };
    let first = assembly.offered(by(LEADER, Term::new(1)), none, || Ok(Keys::default()), NOW);
    assert_eq!(asks(first.unwrap()).len(), 1);
    let later = NOW.after(ASK_AGAIN);
    let again = assembly.offered(by(next, Term::new(2)), none, || panic!("it goes on"), later);
    let Assembled::Asks(wants) = again.unwrap() else {
        panic!("more is to come")
    };
    let [(of, Transfer::Want { term, .. })] = wants.as_slice() else {
        panic!("one: {wants:?}")
    };
    assert_eq!((*of, *term), (next, Term::new(2)));
}

/// What came of the image of a leader whose machine went wrong is not taken for
/// that of the next leader, at the same place.
#[test]
fn an_image_of_another_footprint_is_taken_anew() {
    let leader = held(9, Keys::new(some(0..10, 1), &[]));
    let none = None::<&Held<Keys>>;
    let mut assembly = Assembly::default();
    let by = |footprint| {
        let Transfer::Offer { base, parts, .. } = leader.offer(Term::new(1)).unwrap() else {
            panic!("an offer")
        };
        let sources = Sources::new(LEADER, []);
        Offered::new((Term::new(1), base, footprint), 0, parts, sources)
    };
    let wrong = by(Footprint::new(7));
    let begun = assembly.offered(wrong, none, || Ok(Keys::default()), NOW);
    let head = answer(&leader, asks(begun.unwrap()).remove(0)).remove(0);
    drop(hand(&mut assembly, head, None, NOW));
    let right = by(Footprint::new(8));
    let mut stages = 0;
    let stage = || {
        stages += 1;
        Ok(Keys::default())
    };
    let anew = asks(assembly.offered(right, none, stage, NOW).unwrap());
    let [
        Transfer::Want {
            footprint, span, ..
        },
    ] = anew.as_slice()
    else {
        panic!("one: {anew:?}")
    };
    assert_eq!(*footprint, Footprint::new(8));
    assert_eq!(*span, Span::new(Mark::START, None), "from its start");
    assert_eq!(stages, 1);
}

/// Asks for all of the image of `base(1)`.
fn want(holds: Vec<[u8; 32]>) -> Transfer {
    Transfer::Want {
        term: Term::new(1),
        at: base(1).last(),
        footprint: Footprint::NONE,
        span: Span::new(Mark::START, None),
        holds,
    }
}

#[test]
fn an_answer_ends_after_a_lot_or_many_chunks() {
    let large = Held::new(base(1), vec![vec![1; LOT >> 1]; 3]);
    let sent = answer(&large, want(Vec::new()));
    let rests: Vec<_> = sent.iter().map(rest).collect();
    assert_eq!(rests, vec![Some(Rest::Comes), Some(Rest::Waits)]);
    let named = hash(&vec![1; LOT >> 1]);
    let known = answer(&large, want(vec![named, [0; 32]]));
    assert_eq!(known.len(), 4, "hashes take next to nothing");
    let last = answer(&large, want(vec![named]));
    let last: Vec<_> = last.iter().map(rest).collect();
    assert_eq!(last, vec![Some(Rest::Waits)], "it may have the next too");
    let many = Held::new(base(1), vec![vec![1]; CHUNKS + 1]);
    let most = answer(&many, want(Vec::new()));
    assert_eq!(most.len(), CHUNKS);
    assert_eq!(most.last().and_then(rest), Some(Rest::Waits));
}

fn rest(chunk: &Transfer) -> Option<Rest> {
    match chunk {
        Transfer::Chunk {
            next: Next::Chunk(_, rest) | Next::Known(_, _, rest),
            ..
        } => Some(*rest),
        Transfer::Chunk { .. }
        | Transfer::Offer { .. }
        | Transfer::Want { .. }
        | Transfer::Take { .. }
        | Transfer::Free { .. }
        | Transfer::Lacks { .. } => None,
    }
}

#[test]
fn transfers_go_over_the_wire_and_back() {
    let leader = held(9, Keys::new(some(0..40, 1), &[12, 30]));
    let (term, at) = (Term::new(3), base(9).last());
    let chunk = |next| Transfer::Chunk {
        term,
        at,
        after: mark(4),
        next,
    };
    let wants = [None, Some(mark(9))].map(|until| Transfer::Want {
        term,
        at,
        footprint: Footprint::NONE,
        span: Span::new(mark(4), until),
        holds: vec![[1; 32], [2; 32]],
    });
    let chunks = [
        Next::Chunk(Chunk::new(mark(5), b"bytes".to_vec()), Rest::Comes),
        Next::Known(mark(5), [3; 32], Rest::Waits),
        Next::Nothing,
    ]
    .map(chunk);
    let offer = leader.offer(term).unwrap();
    let take = Transfer::Take {
        term,
        at: at.index(),
    };
    let free = Transfer::Free {
        term,
        at: at.index(),
    };
    let said = [offer, take, free, Transfer::Lacks { at }];
    for transfer in wants.into_iter().chain(chunks).chain(said) {
        let mut out = Vec::new();
        transfer.encode(&mut out).unwrap();
        assert!(Transfer::tags(out[0]));
        assert_eq!(Transfer::decode(&out), Ok(transfer));
        out.push(0);
        assert!(Transfer::decode(&out).is_err(), "trailing bytes");
    }
    assert!(!Transfer::tags(0), "a core's message");
    assert!(Transfer::decode(&[0; 9]).is_err(), "not a transfer");
}

/// Something that happens as images go over.
#[derive(Debug, Clone)]
enum Happens {
    /// The message at this place of those on their way comes, and stays on its
    /// way or not.
    Comes(prop::sample::Index, Stays),
    /// It is lost.
    Lost(prop::sample::Index),
    /// The leader takes a new image, with these keys changed or gone.
    Images(Vec<(u8, Option<u8>)>, Vec<u8>),
    /// The replica takes one of its own.
    Own(Vec<(u8, Option<u8>)>),
    /// The leader offers its image after a while.
    Offers(u64),
    /// The replica starts again, with the leader's image in its stage but for
    /// these changes.
    Restarts(Vec<(u8, Option<u8>)>),
}

#[derive(Debug, Clone, Copy)]
enum Stays {
    There,
    Gone,
}

fn happens() -> impl Strategy<Value = Happens> {
    let changes = || prop::collection::vec((0..60_u8, prop::option::of(0..3_u8)), 0..12);
    let parts = prop::collection::btree_set(0..60_u8, 0..7);
    let stays = prop_oneof![1 => Just(Stays::There), 9 => Just(Stays::Gone)];
    prop_oneof![
        30 => (any::<prop::sample::Index>(), stays).prop_map(|(at, stays)| Happens::Comes(at, stays)),
        2 => any::<prop::sample::Index>().prop_map(Happens::Lost),
        1 => (changes(), parts)
            .prop_map(|(changes, parts)| Happens::Images(changes, parts.into_iter().collect())),
        1 => changes().prop_map(Happens::Own),
        5 => (0..2 * SPAN_AGAIN).prop_map(Happens::Offers),
        1 => changes().prop_map(Happens::Restarts),
    ]
}

fn change(keys: &mut BTreeMap<u8, u8>, changes: Vec<(u8, Option<u8>)>) {
    for (key, value) in changes {
        let _before = match value {
            Some(value) => keys.insert(key, value),
            None => keys.remove(&key),
        };
    }
}

/// A leader, a replica and what is on its way between them.
struct World {
    leader: Held<Keys>,
    own: Held<Keys>,
    assembly: Assembly<Keys>,
    /// Each with who sends it to the replica, or has it from there.
    way: Vec<(NodeId, Transfer)>,
    now: Time,
    stays: u8,
    /// What a new stage comes with.
    left: BTreeMap<u8, u8>,
}

impl World {
    /// The leader's offer: the replica may ask another that took every other
    /// image the leader did, and one that never answers.
    fn offer(&self) -> (NodeId, Transfer) {
        (LEADER, self.leader.offer(Term::new(1)).unwrap())
    }

    /// What `node` sends when it is asked for `span` of the image at `at`.
    fn asked(&self, node: NodeId, (at, span): (Position, Span), holds: &[Hash]) -> Vec<Transfer> {
        let has = match node.get() {
            1 => self.leader.ends_at(at),
            2 => self.leader.ends_at(at) && at.index().get() % 2 == 1,
            _ => return Vec::new(),
        };
        if has {
            return self.leader.chunks(Term::new(1), span, holds).unwrap();
        }
        vec![Transfer::Lacks { at }]
    }

    /// The transfer `transfer` arrives. Returns an image that is whole.
    fn arrives(&mut self, (node, transfer): (NodeId, Transfer)) -> Option<(Base, Keys)> {
        let (stays, left) = (self.stays, &self.left);
        let own = Some(&self.own);
        let assembled = match transfer {
            Transfer::Offer {
                term, base, parts, ..
            } => {
                let stage = || {
                    Ok(Keys {
                        stays,
                        ..Keys::new(left.clone(), &[])
                    })
                };
                let sources = Sources::new(node, [2, 3].map(NodeId::new));
                let offered = Offered::new((term, base, Footprint::NONE), 0, parts, sources);
                self.assembly.offered(offered, own, stage, self.now)
            }
            Transfer::Want {
                at, span, holds, ..
            } => {
                let sent = self.asked(node, (at, span), &holds);
                self.way.extend(sent.into_iter().map(|sent| (node, sent)));
                return None;
            }
            Transfer::Chunk {
                at, after, next, ..
            } => self
                .assembly
                .chunk((node, at), (&after, &next), own, self.now),
            Transfer::Lacks { at } => self.assembly.lacks(node, at, own, self.now),
            Transfer::Take { .. } | Transfer::Free { .. } => return None,
        };
        match assembled.unwrap() {
            Assembled::Asks(asks) => {
                self.way.extend(asks);
                None
            }
            Assembled::Whole {
                leader,
                base,
                stage,
                ..
            } => {
                assert_eq!(leader, LEADER);
                Some((base, stage))
            }
        }
    }
}

proptest! {
    // What goes wrong here takes several images one over another: the usual 256
    // cases seldom have it.
    #![proptest_config(ProptestConfig::with_cases(ProptestConfig::default().cases.max(2048)))]

    /// Whatever is lost, comes twice or in another order, and however often
    /// the leader takes another image, an image that is whole is the one the
    /// leader offered; and one gets whole once nothing is lost.
    #[test]
    fn an_image_that_is_whole_is_the_leaders(
        start in prop::collection::btree_map(0..60_u8, 0..3_u8, 0..60),
        stays in 0..70_u8,
        script in prop::collection::vec(happens(), 0..300),
    ) {
        let mut images = BTreeMap::from([(1_u64, start.clone())]);
        let mut own = start.clone();
        let mut world = World {
            leader: held(1, Keys::new(start.clone(), &[20, 40])),
            own: held(0, Keys::new(start, &[])),
            assembly: Assembly::default(),
            way: Vec::new(),
            now: NOW,
            stays,
            left: BTreeMap::new(),
        };
        for happens in script {
            let whole = match happens {
                Happens::Comes(..) | Happens::Lost(_) if world.way.is_empty() => None,
                Happens::Comes(at, again) => {
                    let at = at.index(world.way.len());
                    let transfer = match again {
                        Stays::There => world.way[at].clone(),
                        Stays::Gone => world.way.remove(at),
                    };
                    world.arrives(transfer)
                }
                Happens::Lost(at) => {
                    let _lost = world.way.remove(at.index(world.way.len()));
                    None
                }
                Happens::Images(changes, parts) => {
                    let (&last, keys) = images.last_key_value().unwrap();
                    let (next, mut keys) = (last.saturating_add(1), keys.clone());
                    change(&mut keys, changes);
                    world.leader = held(next, Keys::new(keys.clone(), &parts));
                    let _none = images.insert(next, keys);
                    None
                }
                Happens::Own(changes) => {
                    change(&mut own, changes);
                    world.own = held(0, Keys::new(own.clone(), &[]));
                    None
                }
                Happens::Restarts(changes) => {
                    world.assembly = Assembly::default();
                    world.left = images.last_key_value().unwrap().1.clone();
                    change(&mut world.left, changes);
                    None
                }
                Happens::Offers(wait) => {
                    world.now = world.now.after(wait);
                    world.arrives(world.offer())
                }
            };
            if let Some((base, stage)) = whole {
                prop_assert_eq!(&stage.pairs, &images[&base.last().index().get()]);
            }
        }
        world.way.clear();
        for _ in 0..1000 {
            let transfer = if world.way.is_empty() {
                world.now = world.now.after(SPAN_AGAIN);
                world.offer()
            } else {
                world.way.remove(0)
            };
            if let Some((base, stage)) = world.arrives(transfer) {
                prop_assert_eq!(&stage.pairs, &images[&base.last().index().get()]);
                return Ok(());
            }
        }
        prop_assert!(false, "it never gets whole");
    }
}
