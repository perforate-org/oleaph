use oleaph_codec::Reader;

use super::Talk;
use crate::fixture::dealt;
use crate::hand::{Place, Seat};

#[test]
fn it_reads_as_it_was_written() {
    let (root, hands) = dealt(3);
    let [first, last] = [0, Place::COUNT - 1].map(|at| Place::new(at).unwrap());
    let hand = hands[1].clone();
    let share = hand.show(Seat::new(1).unwrap(), last).unwrap();
    for talk in [
        Talk::Hand(root, Box::new(hand)),
        Talk::Shares(vec![(root, last, share)]),
        Talk::Shares(Vec::new()),
        Talk::Unopened(vec![(root, first), (root, last)]),
        Talk::Unopened(vec![(root, first); Talk::MOST]),
    ] {
        let mut bytes = Vec::new();
        talk.encode(&mut bytes).unwrap();
        let mut reader = Reader::new(&bytes);
        assert_eq!(Talk::decode(&mut reader), Ok(talk));
        reader.finish().unwrap();
        let mut short = Reader::new(&bytes[..bytes.len() - 1]);
        assert!(Talk::decode(&mut short).is_err());
    }
}

#[test]
fn it_asks_for_no_more_than_one_shows_at_once() {
    let root = dealt(3).0;
    let most = vec![(root, Place::new(0).unwrap()); Talk::MOST + 1];
    let mut bytes = Vec::new();
    Talk::Unopened(most).encode(&mut bytes).unwrap();
    assert!(Talk::decode(&mut Reader::new(&bytes)).is_err());
}
