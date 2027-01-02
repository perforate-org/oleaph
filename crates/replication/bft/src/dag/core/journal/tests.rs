//! A member that writes down what it takes in and makes, and starts
//! again with it.

use oleaph_consensus::NodeId;
use oleaph_wal::{Lsn, Options, Payload as _, Tidy};
use proptest::prelude::*;

use super::{IDLE, Journal, Kept, Record};
use crate::checkpoint::{Height, Milestone};
use crate::dag::Base;
use crate::dag::{
    Batch, Block, BlockId, Closing, Command, Config, Core, Depth, Event, Handover, Parcel, Round,
    Step, Subdag,
};
use crate::fixture::{change_to, closed_to, key, key_in, vouchers};
use crate::view::Epoch;

fn config(node: u64) -> Config {
    Config::new(NodeId::new(node), key(node), vouchers()).restless()
}

/// Opens the journal in `dir`.
fn open(dir: &tempfile::TempDir) -> (Journal, Kept) {
    Journal::open(dir.path(), Options::default()).unwrap()
}

/// The bytes `record` goes into the log as.
fn put(record: &Record<'_>) -> Vec<u8> {
    let mut out = Vec::new();
    record.put(&mut out).unwrap();
    out
}

/// The record of `tag` that holds `held`, as it is.
fn plain(tag: u8, held: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    super::plain(tag, &mut out, |out| out.write_all(held)).unwrap();
    out
}

/// Members 2 to 4 with their blocks of round 1.
fn others() -> (Vec<Core>, Vec<Block>) {
    let mut cores: Vec<Core> = (2..=4).map(|node| Core::new(config(node))).collect();
    let first = cores
        .iter_mut()
        .flat_map(|core| core.handle(Event::Start).made().to_vec())
        .collect();
    (cores, first)
}

/// Tells `core` that `block` came, and writes down what it does.
fn receive(journal: &mut Journal, core: &mut Core, block: &Block) -> Step {
    let step = core.handle(Event::Received(Box::new(block.clone())));
    journal.keep(core, &step).unwrap();
    step
}

#[test]
fn a_member_starts_again_with_the_blocks_it_wrote_down() {
    let dir = tempfile::tempdir().unwrap();
    let (mut journal, kept) = open(&dir);
    assert_eq!(kept, Kept::default());
    let mut core = kept.recover(config(1));
    let (_cores, first) = others();
    let started = core.handle(Event::Start);
    journal.keep(&core, &started).unwrap();
    let own = started.made()[0].clone();
    // It takes two blocks in and makes its block of round 2.
    let one = receive(&mut journal, &mut core, &first[0]);
    assert_eq!(one.taken(), [first[0].header().id()]);
    assert_eq!(one.made(), []);
    let two = receive(&mut journal, &mut core, &first[1]);
    assert_eq!(two.taken(), [first[1].header().id()]);
    let second = two.made()[0].clone();
    assert_eq!(core.round(), Round::new(2));
    drop(journal);
    // What it kept is all four, in the order it took them in, and it
    // makes no other block of the rounds it made one of.
    let (_journal, again) = open(&dir);
    assert_eq!(
        again.blocks(),
        [own, first[0].clone(), first[1].clone(), second.clone()]
    );
    let mut back = again.recover(config(1));
    assert_eq!(back.round(), Round::new(2));
    assert_eq!(back.block(second.header().id()), Some(&second));
    assert_eq!(back.handle(Event::Start).made(), []);
}

#[test]
fn a_member_starts_again_with_the_parcels_its_blocks_name() {
    let dir = tempfile::tempdir().unwrap();
    let (mut journal, kept) = open(&dir);
    let mut core = kept.recover(config(1));
    let (_cores, first) = others();
    let started = core.handle(Event::Start);
    journal.keep(&core, &started).unwrap();
    let load = Parcel::new(&vec![7; (Batch::LIMIT >> 2) + 1]).unwrap();
    let given = core.handle(Event::given(load.clone()));
    journal.keep(&core, &given).unwrap();
    let _one = receive(&mut journal, &mut core, &first[0]);
    let named = receive(&mut journal, &mut core, &first[1]).made()[0].clone();
    assert_eq!(named.header().payload(), load.payload());
    drop(journal);
    let (_journal, again) = open(&dir);
    let back = again.recover(config(1));
    assert_eq!(back.round(), Round::new(2));
    assert_eq!(back.parcel(load.named()), Some(&load));
    // Another member writes down the parcel with the block it took in.
    let other = tempfile::tempdir().unwrap();
    let (mut theirs, _none) = open(&other);
    let member = &mut Core::new(config(2));
    let begun = member.handle(Event::Start);
    theirs.keep(member, &begun).unwrap();
    let own = started.made()[0].clone();
    let _first = receive(&mut theirs, member, &own);
    let made = receive(&mut theirs, member, &first[1]);
    assert_eq!(made.made().len(), 1, "its block of round 2");
    let came = member.handle(Event::Delivered(NodeId::new(1), load.clone()));
    theirs.keep(member, &came).unwrap();
    let took = receive(&mut theirs, member, &named);
    assert_eq!(took.taken(), [named.header().id()]);
    // No block of its own follows: the next that does syncs both.
    drop(theirs);
    let (_theirs, found) = open(&other);
    assert!(found.blocks().contains(&named));
    let theirs_again = found.recover(config(2));
    assert_eq!(theirs_again.parcel(load.named()), Some(&load));
    assert_eq!(theirs_again.block(named.header().id()), Some(&named));
}

#[test]
fn a_record_that_is_none_is_not_read() {
    let mut kept = Kept::default();
    let at = Lsn::new(1);
    let packed = |tag, held: &[u8]| super::packed(tag, |out| out.write_all(held)).unwrap();
    assert!(kept.note(at, &packed(9, &[])).is_err(), "no such record");
    assert!(kept.note(at, &plain(2, &[1, 2, 3])).is_err(), "no parcel");
    assert!(kept.note(at, &plain(1, &[0])).is_err(), "no block");
    assert!(super::block(&plain(2, &[0])).is_err(), "not a block");
    assert!(kept.note(at, &[1, 2, 3]).is_err(), "no frame");
    assert!(
        kept.note(at, &packed(3, &[1, 0, 0, 0, 0, 0, 0, 0]))
            .is_err(),
        "no base"
    );
    assert!(kept.note(at, &plain(3, &[9, 0, 0, 0, 1])).is_err(), "loose");
    assert_eq!(kept, Kept::default());
}

/// Member `node`, whose blocks have their floors three rounds under
/// them, and which lets go of the blocks it does not start again with.
fn shedding(node: u64) -> Config {
    config(node).reaching(Depth::new(3))
}

/// Tells each of `cores` of each of `events`; the first writes down
/// what it does in `journal`, and holds the state of a height as soon
/// as it is committed. Returns the blocks they made, to tell them of
/// next, and the heights the first started again from.
fn carry(journal: &mut Journal, cores: &mut [Core], events: &[Event]) -> (Vec<Event>, Vec<Height>) {
    let mut bases = Vec::new();
    let mut made: Vec<Block> = Vec::new();
    let seats = cores.len();
    let turns = events
        .iter()
        .flat_map(|event| (0..seats).map(move |seat| (event, seat)));
    for (event, seat) in turns {
        let core = &mut cores[seat];
        let step = core.handle(event.clone());
        made.extend(step.made().iter().cloned());
        if seat != 0 {
            continue;
        }
        journal.keep(core, &step).unwrap();
        for height in step.committed().iter().filter_map(Subdag::height) {
            let saved = core.handle(Event::Saved(height));
            journal.keep(core, &saved).unwrap();
            bases.extend(saved.base().map(Base::height));
            made.extend(saved.made().iter().cloned());
        }
    }
    let next = made
        .into_iter()
        .map(|block| Event::Received(Box::new(block)));
    (next.collect(), bases)
}

/// Runs `cores` through `turns`, a round or so each, with a command
/// for each member every sixth and a parcel every seventh, and returns the heights the first
/// started again from: `events` is what they are told of first, and
/// then what the last turn left to tell them.
fn run(
    journal: &mut Journal,
    cores: &mut [Core],
    turns: std::ops::Range<u8>,
    events: &mut Vec<Event>,
) -> Vec<Height> {
    let mut bases = Vec::new();
    for turn in turns {
        if turn.is_multiple_of(6) {
            let command = Command::new(vec![turn; 10]).unwrap();
            events.push(Event::given(command));
        }
        if turn.is_multiple_of(7) {
            let load = Parcel::new(&vec![turn; (Batch::LIMIT >> 2) + 1]).unwrap();
            // They all name it: each holds it before a block does.
            events.push(Event::Delivered(NodeId::new(2), load.clone()));
            events.push(Event::given(load));
        }
        let (next, new) = carry(journal, cores, events);
        *events = next;
        bases.extend(new);
    }
    assert!(bases.is_sorted_by(|one, next| one < next), "{bases:?}");
    bases
}

/// Checks that `journal` reads each of `held` back, and no other block.
fn read_back(journal: &Journal, held: &[Block]) {
    for block in held {
        let read = journal.block(block.header().id()).unwrap();
        assert_eq!(read.as_ref(), Some(block), "as it was written");
    }
    assert_eq!(journal.block(BlockId::new([7; 32])).unwrap(), None);
}

/// The last block may be one that others hold already: once the member rests,
/// it does not take damage to that for a write that was cut short.
#[test]
fn damage_to_the_last_block_is_told_once_the_member_rests() {
    for rests in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let (mut journal, kept) = open(&dir);
        let mut core = kept.recover(config(1));
        let started = core.handle(Event::Start);
        journal.keep(&core, &started).unwrap();
        let mut logs = std::fs::read_dir(dir.path()).unwrap();
        let log = logs.next().unwrap().unwrap().path();
        // The file is longer than what is written to it.
        let written = std::fs::read(&log).unwrap();
        let end = written.iter().rposition(|byte| *byte != 0).unwrap();
        if rests {
            journal.settle().unwrap();
        }
        drop(journal);
        let mut bytes = std::fs::read(&log).unwrap();
        bytes[end - 40] ^= 1;
        std::fs::write(&log, bytes).unwrap();
        match Journal::open(dir.path(), Options::default()) {
            Ok((_, again)) => {
                assert!(!rests, "nobody can tell");
                assert_eq!(again.blocks(), []);
            }
            Err(error) => assert!(rests, "{error}"),
        }
    }
}

#[test]
fn a_journal_gives_back_the_space_it_holds_after_enough_beats_with_nothing_written() {
    let dir = tempfile::tempdir().unwrap();
    let mut options = Options::default();
    options.segment_size = 64;
    let (mut journal, kept) = Journal::open(dir.path(), options).unwrap();
    let mut core = kept.recover(config(1));
    let started = core.handle(Event::Start);
    journal.keep(&core, &started).unwrap();
    journal.beat().unwrap();
    for block in others().1 {
        let _step = receive(&mut journal, &mut core, &block);
    }
    assert_eq!(journal.wal.purge_through(Lsn::new(1)).unwrap(), 1);
    assert_eq!(journal.wal.room(), Tidy::Untidy, "a segment to write over");
    for _ in 0..IDLE {
        journal.beat().unwrap();
        assert_eq!(journal.wal.room(), Tidy::Untidy);
    }
    journal.beat().unwrap();
    assert_eq!(journal.wal.room(), Tidy::Clean);
}

#[test]
fn a_member_starts_again_with_the_base_it_wrote_down_and_the_blocks_since() {
    let dir = tempfile::tempdir().unwrap();
    // A segment for each record: what it lets go of leaves the
    // directory, and nothing else does.
    let mut options = Options::default();
    options.segment_size = 64;
    options.spares = 0;
    let (mut journal, kept) = Journal::open(dir.path(), options.clone()).unwrap();
    assert_eq!(kept.base(), None);
    let mut cores: Vec<Core> = (1..=4).map(|node| Core::new(shedding(node))).collect();
    let files = || std::fs::read_dir(dir.path()).unwrap().count();
    let mut events = vec![Event::Start];
    // It starts again twice, and goes on from what it read back.
    for (turns, least) in [(1..30, 15), (30..60, 45)] {
        let bases = run(&mut journal, &mut cores, turns, &mut events);
        let top = *bases.last().unwrap();
        let held: Vec<Block> = cores[0].held().cloned().collect();
        let last = cores[0].round();
        assert!(last.get() > least, "{last:?}");
        // The records of two floors, and of the rounds since.
        assert!(files() < 60, "{}", files());
        read_back(&journal, &held);
        drop(journal);
        // What it kept is the last base and the blocks it starts again
        // with: none of the rounds two floors under the base's.
        let again;
        (journal, again) = Journal::open(dir.path(), options.clone()).unwrap();
        read_back(&journal, &held);
        let base = again.base().unwrap().clone();
        assert_eq!(base.height(), top);
        let from = base.slot().round().get();
        assert!(from > least, "{from}");
        assert!(held.iter().all(|block| again.blocks().contains(block)));
        let back = again.recover(shedding(1));
        assert_eq!(back.round(), last);
        let taken: Vec<Block> = back.held().cloned().collect();
        assert_eq!(taken, held);
        assert!(taken.iter().all(|of| of.header().round().get() + 6 > from));
        let mut named = taken.iter().filter_map(|of| of.header().payload().apart());
        assert!(named.all(|parcel| back.parcel(parcel).is_some()));
        cores[0] = back;
        events.push(Event::Start);
    }
}

#[test]
fn a_base_costs_its_member_one_record() {
    let dir = tempfile::tempdir().unwrap();
    let (mut journal, _kept) = open(&dir);
    let mut cores: Vec<Core> = (1..=4).map(|node| Core::new(shedding(node))).collect();
    let bases = run(&mut journal, &mut cores, 1..30, &mut vec![Event::Start]);
    assert!(bases.len() > 2, "{bases:?}");
    // The members' blocks of each round, each once, the parcels that
    // four of them name of four turns, and a record for each base.
    let blocks = cores[0].round().get() * 4 + 4;
    let most = blocks + 16 + u64::try_from(bases.len()).unwrap();
    let written = journal.wal.next_lsn().get();
    assert!(written <= most, "{written} records, of {most}");
}

#[test]
fn a_member_starts_again_in_the_epoch_it_went_on_to() {
    let dir = tempfile::tempdir().unwrap();
    let (mut journal, _kept) = open(&dir);
    let mut cores: Vec<Core> = (1..=4).map(|node| Core::new(shedding(node))).collect();
    let mut events = vec![Event::Start];
    let bases = run(&mut journal, &mut cores, 1..14, &mut events);
    // The epoch ends at the last height the first member saved the
    // state of, and the next committee starts with none of its blocks.
    let last = *bases.last().unwrap();
    assert_eq!(cores[0].base(last), None, "saved, and asked for no more");
    let ended = cores[1].base(last).unwrap();
    let change = closed_to(1, &[1, 2, 3, 4]);
    let handover = Handover::after(&shedding(1), &[], &change, ended.scores().clone()).unwrap();
    assert_eq!(handover.epoch(), Epoch::new(1));
    let opening = ended.opening(handover.epoch());
    let next = |node| handover.seat(shedding(node), Some(key_in(1, node)));
    let seated = (1..=4).map(|node| Core::resume(next(node), opening.clone(), [], []));
    let mut seated: Vec<Core> = seated.collect();
    // It closed the epoch first, and starts again there until it goes on.
    let closing = Closing::new(
        &shedding(1),
        change_to(1, &[1, 2, 3, 4]).change().clone(),
        Milestone::NONE,
        &ended,
    );
    journal.close(&closing).unwrap();
    drop(journal);
    let (mut closed, waits) = open(&dir);
    assert_eq!(waits.closing(), Some(&closing));
    assert_eq!(waits.handover(), None);
    assert!(!waits.blocks().is_empty(), "the others may lack them");
    let epoch = handover.clone();
    closed.succeed(epoch, &seated[0], &opening).unwrap();
    drop(closed);
    let (mut later, kept) = open(&dir);
    assert_eq!(kept.handover(), Some(&handover));
    assert_eq!(kept.closing(), None);
    assert_eq!(kept.base(), Some(&opening));
    assert!(kept.blocks().is_empty(), "none of the epoch before");
    // It goes on, and starts again where it kept a state since: in the
    // same epoch.
    let since = run(&mut later, &mut seated, 1..20, &mut vec![Event::Start]);
    let top = since.last().copied().unwrap();
    assert!(top > opening.height(), "the heights go on");
    drop(later);
    let (_journal, again) = open(&dir);
    assert_eq!(again.handover(), Some(&handover));
    assert_eq!(again.base().map(Base::height), Some(top));
    // Of where it would start and where its shard kept a state, the later.
    let newer = again.base().unwrap().clone();
    assert_eq!(kept.reaching(newer.clone()).base(), Some(&newer));
    let again = again.reaching(opening);
    assert_eq!(again.base(), Some(&newer));
    let back = again.recover(next(1));
    assert_eq!(back.round(), seated[0].round());
    let own = back
        .held()
        .find(|block| block.header().author() == NodeId::new(1));
    assert_eq!(own.unwrap().header().epoch(), Epoch::new(1));
}

#[test]
fn what_a_member_wrote_down_before_a_base_counts_no_more() {
    let dir = tempfile::tempdir().unwrap();
    let (mut journal, _kept) = open(&dir);
    let mut cores: Vec<Core> = (1..=4).map(|node| Core::new(shedding(node))).collect();
    let bases = run(&mut journal, &mut cores, 1..11, &mut vec![Event::Start]);
    let top = bases.last().copied();
    assert!(top.is_some());
    drop(journal);
    // One segment holds it all: the blocks written before those the
    // base goes with are there yet, and are not read as kept.
    let (_journal, again) = open(&dir);
    let names = again.blocks().iter().map(|block| block.header().id());
    let mut names: Vec<_> = names.collect();
    let all = names.len();
    names.sort_unstable();
    names.dedup();
    assert_eq!(names.len(), all);
    assert_eq!(again.base().map(Base::height), top);
}

#[test]
fn a_member_that_took_the_state_of_the_others_starts_again_there() {
    let dirs = [(); 2].map(|()| tempfile::tempdir().unwrap());
    let (mut ahead, _kept) = open(&dirs[0]);
    let mut cores: Vec<Core> = (1..=4).map(|node| Core::new(shedding(node))).collect();
    let bases = run(&mut ahead, &mut cores, 1..11, &mut vec![Event::Start]);
    let base = cores[1].base(*bases.last().unwrap()).unwrap();
    // The first starts anew, and leaps to what the others hold.
    let (mut journal, _nothing) = open(&dirs[1]);
    let mut behind = Core::new(shedding(1));
    let started = behind.handle(Event::Start);
    journal.keep(&behind, &started).unwrap();
    behind.leap(base.clone());
    journal.rebase(&behind, &base).unwrap();
    drop(journal);
    let (_journal, again) = open(&dirs[1]);
    assert_eq!(again.base(), Some(&base));
}

#[test]
fn blocks_written_down_twice_are_taken_in_once() {
    // A member that lost power while it wrote down again the blocks it
    // starts again with, before the base that goes with them.
    let mut core = Core::new(config(1));
    let own = core.handle(Event::Start).made()[0].clone();
    let written = put(&Record::Block(&own));
    let mut kept = Kept::default();
    let at = Lsn::new(1);
    kept.note(at, &written).unwrap();
    kept.note(at, &written).unwrap();
    assert_eq!(kept.blocks(), [own.clone(), own]);
    let mut back = kept.recover(config(1));
    assert_eq!(back.round(), Round::new(1));
    assert_eq!(back.handle(Event::Start).made(), []);
}

#[test]
fn a_block_and_a_parcel_are_written_as_they_travel() {
    let mut core = Core::new(config(1));
    let load = Parcel::new(&vec![7; (Batch::LIMIT >> 2) + 1]).unwrap();
    let written = put(&Record::Parcel(&load));
    assert_eq!(written, plain(super::PARCEL, load.packed()));
    assert!(written.len() * 10 < load.bytes().len(), "packed before");
    let own = core.handle(Event::Start).made()[0].clone();
    let mut message = Vec::new();
    own.encode(&mut message).unwrap();
    let kept = put(&Record::Block(&own));
    assert_eq!(kept, plain(super::BLOCK, &message));
    assert!(kept.len() < message.len() + 16);
    assert_eq!(super::block(&kept).unwrap(), own);
}

#[test]
fn a_record_that_is_packed_takes_less_than_what_it_holds() {
    let written = super::packed(super::CLOSING, |out| out.write_all(&[7; 1_000])).unwrap();
    assert!(written.len() < 100, "{}", written.len());
    assert_eq!(put(&Record::Packed(written.clone())), written);
}

proptest! {
    #[test]
    fn what_is_written_comes_back(
        tag in prop_oneof![1_u8..6, any::<u8>()],
        held in proptest::collection::vec(prop_oneof![Just(0), any::<u8>()], 0..2000),
    ) {
        let written = match tag {
            super::BLOCK | super::PARCEL => plain(tag, &held),
            _ => super::packed(tag, |out| out.write_all(&held)).unwrap(),
        };
        let (read, back) = super::unpack(&written).unwrap();
        prop_assert_eq!((read, &*back), (tag, &held[..]));
    }
}
