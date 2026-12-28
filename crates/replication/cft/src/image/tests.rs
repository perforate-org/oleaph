//! Images by their chunks, and the transfer that assembles them.

use std::io;

use super::{ASK_AGAIN, Assembled, Assembly, Held, Image, Manifest, Stage, Transfer, hash};
use crate::log::Base;
use crate::position::{Index, Position, Term, Time};

const NOW: Time = Time::from_millis(1000);

fn base(index: u64) -> Base {
    Base::new(Position::new(Index::new(index), Term::new(1)), None)
}

fn chunks(names: &[&str]) -> Vec<Vec<u8>> {
    names.iter().map(|name| name.as_bytes().to_vec()).collect()
}

fn held(index: u64, names: &[&str]) -> Held<Vec<Vec<u8>>> {
    Held::name(base(index), chunks(names)).unwrap()
}

/// The leader's offer of `held`, as the replica takes it apart.
fn offer(held: &Held<Vec<Vec<u8>>>) -> (Term, Base, Manifest) {
    let Transfer::Offer {
        term,
        base,
        manifest,
    } = held.offer(Term::new(1))
    else {
        panic!("an offer")
    };
    (term, base, manifest)
}

fn lacks(assembled: &Assembled<Vec<Vec<u8>>>) -> Vec<u32> {
    match assembled {
        Assembled::Ask(Transfer::Want { lacks, .. }) => lacks.clone(),
        Assembled::Ask(_) | Assembled::Nothing | Assembled::Whole { .. } => panic!("it asks"),
    }
}

/// Chunk `index` of `held`, as the leader sends it.
fn chunk(held: &Held<Vec<Vec<u8>>>, index: u32) -> (Position, u32, Vec<u8>) {
    let Some(Transfer::Chunk {
        at, index, bytes, ..
    }) = held.chunks(Term::new(1), &[index]).unwrap().pop()
    else {
        panic!("a chunk")
    };
    (at, index, bytes)
}

/// Hands `assembly` chunk `index` of `held`.
fn send(
    assembly: &mut Assembly<Vec<Vec<u8>>>,
    held: &Held<Vec<Vec<u8>>>,
    index: u32,
) -> Assembled<Vec<Vec<u8>>> {
    let (at, index, bytes) = chunk(held, index);
    assembly.chunk(at, index, bytes, NOW).unwrap()
}

fn whole(assembled: Assembled<Vec<Vec<u8>>>) -> Vec<Vec<u8>> {
    match assembled {
        Assembled::Whole { stage, .. } => stage,
        Assembled::Ask(_) | Assembled::Nothing => panic!("the image is whole"),
    }
}

fn nothing(assembled: &Assembled<Vec<Vec<u8>>>) -> bool {
    matches!(assembled, Assembled::Nothing)
}

#[test]
fn a_replica_fetches_only_the_chunks_it_does_not_hold() {
    let leader = held(9, &["a", "b2", "c", "d2"]);
    let own = held(5, &["a", "b", "c", "d"]);
    let mut assembly = Assembly::default();
    let now = Time::from_millis(1000);
    let asked = assembly
        .offered(offer(&leader), Some(&own), || Ok(Vec::new()), now)
        .unwrap();
    assert_eq!(lacks(&asked), vec![1, 3]);
    assert!(
        nothing(&send(&mut assembly, &leader, 3)),
        "a chunk out of order waits for the one before it"
    );
    assert_eq!(
        whole(send(&mut assembly, &leader, 1)),
        chunks(&["a", "b2", "c", "d2"]),
        "the stage takes every chunk, in order"
    );
}

#[test]
fn an_image_whose_chunks_it_holds_is_whole_at_once() {
    let leader = held(9, &["a", "b"]);
    let own = held(5, &["b", "a"]);
    let mut assembly = Assembly::default();
    let assembled = assembly
        .offered(
            offer(&leader),
            Some(&own),
            || Ok(Vec::new()),
            Time::from_millis(1000),
        )
        .unwrap();
    assert_eq!(whole(assembled), chunks(&["a", "b"]));
}

#[test]
fn an_empty_image_is_whole_at_once() {
    let leader = held(9, &[]);
    let mut assembly = Assembly::default();
    let assembled = assembly
        .offered(
            offer(&leader),
            None::<&Held<Vec<Vec<u8>>>>,
            || Ok(Vec::new()),
            Time::from_millis(1000),
        )
        .unwrap();
    assert!(whole(assembled).is_empty());
}

#[test]
fn the_same_offer_asks_again_only_after_a_while() {
    let leader = held(9, &["a", "b"]);
    let mut assembly = Assembly::<Vec<Vec<u8>>>::default();
    let none = None::<&Held<Vec<Vec<u8>>>>;
    let start = Time::from_millis(1000);
    let first = assembly
        .offered(offer(&leader), none, || Ok(Vec::new()), start)
        .unwrap();
    assert_eq!(lacks(&first), vec![0, 1]);
    assert!(nothing(&send(&mut assembly, &leader, 0)));
    let soon = start.after(ASK_AGAIN - 1);
    assert!(
        nothing(
            &assembly
                .offered(offer(&leader), none, || panic!("no new stage"), soon)
                .unwrap()
        ),
        "the chunks may be on their way"
    );
    let later = start.after(ASK_AGAIN);
    let again = assembly
        .offered(offer(&leader), none, || panic!("no new stage"), later)
        .unwrap();
    assert_eq!(lacks(&again), vec![1], "only what is still lacking");
    let after = later.after(1);
    assert!(
        nothing(
            &assembly
                .offered(offer(&leader), none, || panic!("no new stage"), after)
                .unwrap()
        ),
        "the wait starts again from the new ask"
    );
}

#[test]
fn a_damaged_chunk_drops_the_image_and_the_next_offer_starts_it_again() {
    let leader = held(9, &["a", "b"]);
    let none = None::<&Held<Vec<Vec<u8>>>>;
    let mut assembly = Assembly::default();
    let now = Time::from_millis(1000);
    let _asked = assembly
        .offered(offer(&leader), none, || Ok(Vec::new()), now)
        .unwrap();
    let (at, index, _) = chunk(&leader, 0);
    assert!(nothing(
        &assembly.chunk(at, index, b"x".to_vec(), NOW).unwrap()
    ));
    assert!(
        nothing(&send(&mut assembly, &leader, 1)),
        "nothing is being assembled any more"
    );
    let asked = assembly
        .offered(offer(&leader), none, || Ok(Vec::new()), now)
        .unwrap();
    assert_eq!(lacks(&asked), vec![0, 1], "a new image, from nothing");
}

#[test]
fn stray_and_repeated_chunks_do_nothing() {
    let leader = held(9, &["a", "b"]);
    let other = held(8, &["a", "b"]);
    let none = None::<&Held<Vec<Vec<u8>>>>;
    let mut assembly = Assembly::default();
    let (at, index, bytes) = chunk(&leader, 0);
    assert!(
        nothing(&assembly.chunk(at, index, bytes.clone(), NOW).unwrap()),
        "no image is being assembled"
    );
    let _asked = assembly
        .offered(
            offer(&leader),
            none,
            || Ok(Vec::new()),
            Time::from_millis(1000),
        )
        .unwrap();
    let (other_at, _, _) = chunk(&other, 0);
    assert!(
        nothing(&assembly.chunk(other_at, index, bytes.clone(), NOW).unwrap()),
        "another image's"
    );
    assert!(
        nothing(&assembly.chunk(at, 7, bytes.clone(), NOW).unwrap()),
        "past the last"
    );
    assert!(nothing(
        &assembly.chunk(at, index, bytes.clone(), NOW).unwrap()
    ));
    assert!(
        nothing(&assembly.chunk(at, index, bytes, NOW).unwrap()),
        "one that is in already"
    );
    assert_eq!(whole(send(&mut assembly, &leader, 1)), chunks(&["a", "b"]));
}

/// A stage whose disk fails.
struct Failing;

impl Stage for Failing {
    fn put(&mut self, _chunk: &[u8]) -> io::Result<()> {
        Err(io::Error::other("the disk fails"))
    }
}

#[test]
fn a_stage_that_fails_drops_the_image() {
    let leader = held(9, &["a"]);
    let mut assembly = Assembly::default();
    let none = None::<&Held<Vec<Vec<u8>>>>;
    let now = Time::from_millis(1000);
    let _asked = assembly
        .offered(offer(&leader), none, || Ok(Failing), now)
        .unwrap();
    let (at, index, bytes) = chunk(&leader, 0);
    assert!(assembly.chunk(at, index, bytes.clone(), NOW).is_err());
    assert!(
        matches!(
            assembly.chunk(at, index, bytes, NOW),
            Ok(Assembled::Nothing)
        ),
        "nothing is being assembled any more"
    );
}

#[test]
fn a_held_image_names_and_finds_its_chunks() {
    let own = held(5, &["a", "b"]);
    assert!(own.ends_at(base(5).last()));
    assert!(!own.ends_at(base(6).last()));
    assert_eq!(own.find(&hash(b"b")).unwrap(), Some(b"b".to_vec()));
    assert_eq!(own.find(&hash(b"c")).unwrap(), None);
    assert!(
        own.chunks(Term::new(1), &[5]).unwrap().is_empty(),
        "none past the last"
    );
    let Transfer::Offer { manifest, .. } = own.offer(Term::new(1)) else {
        panic!("an offer")
    };
    assert_eq!(manifest.total(), 2);
}

/// An image that says it has more chunks than it can read.
struct Short;

impl Image for Short {
    fn count(&self) -> u32 {
        1
    }

    fn chunk(&self, _index: u32) -> io::Result<Option<Vec<u8>>> {
        Ok(None)
    }
}

#[test]
fn an_image_that_cannot_read_a_chunk_it_counts_is_not_held() {
    assert!(Held::name(base(1), Short).is_err());
}

#[test]
fn transfers_go_over_the_wire_and_back() {
    let leader = held(9, &["a", "bb"]);
    let (at, index, bytes) = chunk(&leader, 1);
    for transfer in [
        leader.offer(Term::new(3)),
        Transfer::Want {
            term: Term::new(3),
            at,
            lacks: vec![0, 1],
        },
        Transfer::Chunk {
            term: Term::new(3),
            at,
            index,
            bytes,
        },
    ] {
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

#[test]
fn a_replica_asks_for_a_few_chunks_at_a_time() {
    let names: Vec<String> = (0..20).map(|index| format!("c{index}")).collect();
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    let leader = held(9, &names);
    let none = None::<&Held<Vec<Vec<u8>>>>;
    let mut assembly = Assembly::default();
    let mut asked = lacks(
        &assembly
            .offered(offer(&leader), none, || Ok(Vec::new()), NOW)
            .unwrap(),
    );
    assert_eq!(asked, (0..8).collect::<Vec<u32>>());
    // The second does not come: the others do, each bringing the next.
    for index in [0, 2, 3, 4, 5, 6, 7] {
        asked.extend(lacks(&send(&mut assembly, &leader, index)));
    }
    assert_eq!(asked, (0..15).collect::<Vec<u32>>());
    // A chunk that came puts off asking again.
    let (at, eighth, bytes) = chunk(&leader, 8);
    let came = NOW.after(ASK_AGAIN);
    let next = assembly.chunk(at, eighth, bytes, came).unwrap();
    assert_eq!(lacks(&next), vec![15]);
    let offered = |to: &mut Assembly<Vec<Vec<u8>>>, now| {
        to.offered(offer(&leader), none, || panic!("no new stage"), now)
            .unwrap()
    };
    assert!(nothing(&offered(&mut assembly, came.after(1))));
    let again = offered(&mut assembly, came.after(ASK_AGAIN));
    assert_eq!(lacks(&again), vec![1, 9, 10, 11, 12, 13, 14, 15]);
    let mut last = send(&mut assembly, &leader, 1);
    for index in 9..20 {
        assert!(!matches!(last, Assembled::Whole { .. }), "{index} lacks");
        last = send(&mut assembly, &leader, index);
    }
    assert_eq!(whole(last), chunks(&names));
}
