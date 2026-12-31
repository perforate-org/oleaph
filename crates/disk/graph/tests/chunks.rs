//! Partitions cut into chunks and put back together are the partitions
//! they were cut from.
#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "test code: a failure should panic with context"
)]

use lara_graph::{Direction, EdgeLabel};
use oleaph_codec::DecodeError;
use oleaph_graph::{
    Applied, Assembly, CHUNK_PAGES, Change, Checking, Ends, GlobalVertexId, Keeping, Partitions,
    Tract, Vgp, Writing,
};

const FOLLOWS: EdgeLabel = EdgeLabel::new(0);

fn add(partitions: &mut Partitions, vgp: u32) -> GlobalVertexId {
    let Applied::Added(vertex) = partitions
        .apply(&Change::AddNode {
            vgp: Vgp::new(vgp),
            labels: Vec::new(),
        })
        .unwrap()
    else {
        panic!("a node change adds a vertex")
    };
    vertex
}

/// Partition `vgp`, in a graph of its own.
const fn alone(vgp: u32) -> Tract {
    Tract::of(Vgp::new(vgp))
}

fn link(partitions: &mut Partitions, from: GlobalVertexId, to: GlobalVertexId) {
    let _: Applied = partitions
        .apply(&Change::AddEdge(Ends::new(from, FOLLOWS, to)))
        .unwrap();
}

/// Every chunk of `partitions`, in order.
fn chunks(partitions: &Partitions) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    let mut after = None;
    while let Some((chunk, mark)) = partitions.chunk_after(after) {
        out.push(chunk);
        after = Some(mark);
        // A cut that does not move on would never end.
        assert!(out.len() <= 1_000, "chunks without end");
    }
    out
}

/// The partitions `chunks` hold, and whether every one came in whole.
fn assembled(chunks: &[Vec<u8>]) -> Result<(Partitions, bool), DecodeError> {
    let mut partitions = Partitions::default();
    for chunk in chunks {
        let _mark = partitions.take_chunk(chunk, Checking::Whole, |_| Some(Keeping::Held))?;
    }
    let whole = !partitions.is_assembling();
    Ok((partitions, whole))
}

#[test]
fn partitions_come_back_from_their_chunks() {
    let mut partitions = Partitions::default();
    partitions.cover(Vec::new());
    let hub = add(&mut partitions, 3);
    // Enough edges at one vertex that its partition takes several chunks.
    for i in 0..40_000_u32 {
        let other = add(&mut partitions, [3, 9, 70][usize::try_from(i % 3).unwrap()]);
        link(&mut partitions, hub, other);
    }
    let chunks = chunks(&partitions);
    let pages: usize = chunks
        .iter()
        .map(|chunk| chunk.len().div_euclid(4096))
        .sum();
    assert!(
        chunks.len() > 3,
        "{} chunks of at most {CHUNK_PAGES} pages, {pages} pages",
        chunks.len()
    );
    assert_eq!(
        partitions.chunk_count(),
        u64::try_from(chunks.len()).unwrap(),
        "counted as cut"
    );
    // The second chunk of partition 3, said to be of partition 9.
    let [first, second, ..] = chunks.as_slice() else {
        panic!("partition 3 takes several chunks")
    };
    let mut astray = second.clone();
    if let Some(tract) = astray.get_mut(0..8) {
        tract.copy_from_slice(&[9_u32, 9].map(u32::to_le_bytes).concat());
    }
    let mut partial = Assembly::default();
    assert!(
        partial.take(first).unwrap().1.is_none(),
        "partition 3 is part way in"
    );
    assert!(!partial.is_idle(), "nor is the assembly idle");
    // The second chunk without the first, of a partition said to hold
    // more pages than it does, so that the chunk is not its last.
    let mut alone = second.clone();
    if let Some(count) = alone.get_mut(9..13) {
        let held = u32::from_le_bytes(count.try_into().unwrap());
        count.copy_from_slice(&(held + 16).to_le_bytes());
    }
    assert_eq!(
        Assembly::default()
            .take(&alone)
            .map(|(_, taken)| taken.is_some()),
        Err(DecodeError::Invalid),
        "a partition's second chunk without its first"
    );
    // The second chunk's header alone, carrying no page.
    let mut bare = second.clone();
    bare.truncate(21);
    if let Some(count) = bare.get_mut(17..21) {
        count.copy_from_slice(&0_u32.to_le_bytes());
    }
    let mut waiting = Assembly::default();
    assert!(waiting.take(first).unwrap().1.is_none());
    assert_eq!(
        waiting.take(&bare).map(|(_, taken)| taken.is_some()),
        Err(DecodeError::Invalid),
        "a chunk with no page part way through a partition"
    );
    let mut into = Partitions::default();
    let _: oleaph_graph::Mark = into
        .take_chunk(first, Checking::Whole, |_| Some(Keeping::Held))
        .unwrap();
    assert!(into.is_assembling(), "the partitions are taking one in");
    assert_eq!(
        partial.take(&astray).map(|(_, taken)| taken.is_some()),
        Err(DecodeError::Invalid),
        "a chunk of another partition part way through one"
    );
    let (back, whole) = assembled(&chunks).unwrap();
    assert!(whole, "every partition came in whole");
    assert!(back == partitions, "the same partitions, byte for byte");
    let mut out = back.neighbors(hub, FOLLOWS, Direction::Outgoing).unwrap();
    let mut was = partitions
        .neighbors(hub, FOLLOWS, Direction::Outgoing)
        .unwrap();
    out.sort_unstable();
    was.sort_unstable();
    assert_eq!(out, was, "the ghosts are read back");
    assert_eq!(out.len(), 40_000);
}

#[test]
fn an_unchanged_partition_cuts_the_same_chunks() {
    let mut partitions = Partitions::default();
    partitions.cover(Vec::new());
    let (a, b) = (add(&mut partitions, 1), add(&mut partitions, 2));
    link(&mut partitions, a, b);
    let before = chunks(&partitions);
    let _third = add(&mut partitions, 2);
    let after = chunks(&partitions);
    assert_eq!(before.first(), after.first(), "partition 1 did not change");
    assert_ne!(before.get(1), after.get(1), "partition 2 did");
}

#[test]
fn chunks_out_of_order_or_damaged_are_refused() {
    let mut partitions = Partitions::default();
    partitions.cover(Vec::new());
    let (a, b) = (add(&mut partitions, 1), add(&mut partitions, 2));
    link(&mut partitions, a, b);
    let chunks = chunks(&partitions);
    assert_eq!(chunks.len(), 2, "one chunk a small partition");
    let mut refusing = Partitions::default();
    assert_eq!(
        refusing.take_chunk(chunks.first().unwrap(), Checking::Whole, |_| None),
        Err(DecodeError::Invalid),
        "a partition the shard does not hold"
    );
    assert!(!refusing.is_assembling());
    assert_eq!(refusing.held().count(), 0);
    let mut taking = Partitions::default();
    let _: oleaph_graph::Mark = taking
        .take_chunk(chunks.first().unwrap(), Checking::Whole, |_| {
            Some(Keeping::Held)
        })
        .unwrap();
    assert!(
        !taking.is_assembling(),
        "a partition of one chunk is in whole"
    );
    assert_eq!(taking.held().count(), 1);
    let mut partial = Assembly::default();
    let mut cut = chunks.first().unwrap().clone();
    cut.truncate(cut.len() - 1);
    assert!(partial.take(&cut).is_err(), "a chunk cut short");
    assert!(partial.is_idle());
    // The header's magic, past the 21 bytes of the chunk's own header.
    let mut damaged = chunks.first().unwrap().clone();
    if let Some(byte) = damaged.get_mut(21) {
        *byte ^= 0xFF;
    }
    assert_eq!(
        assembled(&[damaged]).map(|(_, whole)| whole),
        Err(DecodeError::Invalid),
        "a graph that does not open"
    );
    let mut empty = chunks.first().unwrap().clone();
    empty.truncate(21);
    if let Some(count) = empty.get_mut(17) {
        *count = 0;
    }
    assert_eq!(
        Assembly::default()
            .take(&empty)
            .map(|(_, taken)| taken.is_some()),
        Err(DecodeError::Invalid),
        "a chunk with no page"
    );
}

/// A chunk that says that it carries `count` pages from `first` on, of the
/// `of` of partition 1's own graph: all zeros.
fn raw(of: u32, first: u32, count: u32) -> Vec<u8> {
    let head = [of, first, count].map(u32::to_le_bytes).concat();
    let pages = vec![0_u8; 4096].repeat(usize::try_from(count).unwrap());
    let sheet = [1, 0, 0, 0, 1, 0, 0, 0, 2];
    [sheet.as_slice(), &head, &pages].concat()
}

#[test]
fn a_chunk_of_more_pages_than_its_partition_or_of_another_size_is_refused() {
    let take = |partial: &mut Assembly, chunk: Vec<u8>| {
        let taken = partial.take(&chunk);
        taken.map(|(mark, whole)| (mark.tract(), whole.is_some()))
    };
    let mut partial = Assembly::default();
    assert_eq!(
        take(&mut partial, raw(16, 0, 17)),
        Err(DecodeError::Invalid)
    );
    let first = Ok((alone(1), false));
    assert_eq!(take(&mut partial, raw(32, 0, 16)), first);
    let other = take(&mut partial, raw(48, 16, 16));
    assert_eq!(other, Err(DecodeError::Invalid), "of another size");
    assert_eq!(take(&mut partial, raw(32, 0, 16)), first);
    let last = take(&mut partial, raw(32, 16, 16));
    assert_eq!(last, Ok((alone(1), true)), "of the same");
}

#[test]
fn a_graph_goes_with_all_of_its_partitions_or_not() {
    let mut held = Partitions::default();
    let _vertex = add(&mut held, 4);
    held.cut(Vgp::new(3)).unwrap();
    held.cut(Vgp::new(7)).unwrap();
    let digests = |first, last| held.digests(Vgp::new(first)..=Vgp::new(last));
    assert!(digests(3, 6).is_some_and(|chunks| !chunks.is_empty()));
    assert_eq!(digests(0, 9), digests(3, 6), "and others that none has");
    assert_eq!(digests(3, 5), None, "without its last");
    assert_eq!(digests(4, 6), None, "without its first");
    assert_eq!(digests(4, 5), None, "without either");
    assert_eq!(digests(7, 9), Some(vec![]), "none of them");
}

/// Brings the partitions from 0 to 100 of `into` on their way in to the
/// same as in `from`: only the chunks whose digests differ. How many that
/// took.
fn stage(into: &mut Partitions, from: &Partitions) -> usize {
    let all = Vgp::new(0)..=Vgp::new(100);
    let staged = into.digests(all.clone()).unwrap();
    let missing: Vec<_> = from
        .digests(all.clone())
        .unwrap()
        .into_iter()
        .filter(|chunk| !staged.contains(chunk))
        .collect();
    for (from_page, _) in &missing {
        let chunk = from.chunk_from(*from_page).unwrap();
        assert_eq!(into.can_stage(&chunk), Some(from_page.tract()), "it can be");
        assert_eq!(into.stage(&chunk), Ok(from_page.tract()), "staged");
    }
    assert_eq!(
        into.digests(all.clone()),
        from.digests(all),
        "nothing is missing"
    );
    missing.len()
}

#[test]
fn a_partition_on_its_way_in_is_no_graph_until_it_lands() {
    let mut giver = Partitions::default();
    giver.cover(Vec::new());
    let hub = add(&mut giver, 3);
    for _ in 0..40_000 {
        let other = add(&mut giver, 9);
        link(&mut giver, hub, other);
    }
    let mut taker = Partitions::default();
    taker.cover(Vec::new());
    let own = add(&mut taker, 5);
    let wanted = giver_and(&giver, &taker);
    let full = stage(&mut taker, &wanted);
    assert!(full > 3, "{full} chunks");
    assert_eq!(taker.held().collect::<Vec<_>>(), [alone(5)], "not held");
    assert!(taker.can_land());

    // The giver goes on changing, and what changed is all there is to send.
    let _late = add(&mut giver, 9);
    let changed = giver_and(&giver, &taker);
    let again = stage(&mut taker, &changed);
    assert!(again < full, "{again} of {full} chunks sent again");

    // Its chunks and its footprint are those of any partition.
    let kept = |tract: Tract| match tract.first().get() {
        5 => Some(Keeping::Held),
        _ => Some(Keeping::Arriving),
    };
    let mut copy = Partitions::default();
    for chunk in chunks(&taker) {
        let _mark = copy.take_chunk(&chunk, Checking::Whole, kept).unwrap();
    }
    assert!(copy == taker, "a copy has the same on its way in");
    assert_eq!(taker.footprints().count(), 3);
    let twice = chunks(&taker);
    let twice = twice
        .iter()
        .map(|chunk| copy.take_chunk(chunk, Checking::Whole, kept));
    assert_eq!(
        twice.filter(Result::is_err).count(),
        3,
        "each is in already"
    );

    let mut turned_back = taker.clone();
    turned_back.turn_back();
    assert_eq!(turned_back.footprints().count(), 1, "its own alone");
    assert!(
        turned_back != taker,
        "what is on its way in tells them apart"
    );

    taker.land();
    assert_eq!(taker.held().count(), 3);
    assert_eq!(
        taker.neighbors(hub, FOLLOWS, Direction::Outgoing).unwrap(),
        giver.neighbors(hub, FOLLOWS, Direction::Outgoing).unwrap()
    );
    assert_eq!(
        taker.neighbors(own, FOLLOWS, Direction::Outgoing),
        Ok(vec![])
    );
    let held = giver.chunk_after(None).unwrap().0;
    assert_eq!(
        taker.stage(&held),
        Err(DecodeError::Invalid),
        "a partition held already"
    );
}

/// The partitions of `giver` and those `taker` holds: what `taker` is to
/// have once they are in.
fn giver_and(giver: &Partitions, taker: &Partitions) -> Partitions {
    let mut all = giver.clone();
    for tract in taker.held() {
        let graph = taker.graph(tract.first()).unwrap().clone();
        all.take(tract, graph).unwrap();
    }
    all
}

#[test]
fn a_partition_staged_in_part_does_not_land() {
    let mut giver = Partitions::default();
    giver.cover(Vec::new());
    let hub = add(&mut giver, 3);
    for _ in 0..40_000 {
        let other = add(&mut giver, 3);
        link(&mut giver, hub, other);
    }
    let mut taker = Partitions::default();
    taker.cover(Vec::new());
    let (_, second) = giver.chunk_after(None).unwrap();
    let (rest, _) = giver.chunk_after(Some(second)).unwrap();
    assert_eq!(taker.stage(&rest), Ok(alone(3)));
    assert!(!taker.can_land(), "its first pages are missing");
    taker.land();
    assert_eq!(taker.footprints().count(), 0, "nothing is left of it");

    // One staged before when it had more pages starts again.
    let _more = stage(&mut taker, &giver);
    let mut small = Partitions::default();
    small.cover(Vec::new());
    let _one = add(&mut small, 3);
    let _less = stage(&mut taker, &small);
    assert!(taker.can_land());
    taker.land();
    assert!(taker.eq(&small), "the giver's last pages alone");
}

#[test]
fn a_side_of_a_cut_moves_with_all_it_is_kept_as() {
    let mut giver = Partitions::default();
    let hub = add(&mut giver, 3);
    for at in 0..3_000_u32 {
        let other = add(&mut giver, 3 + at % 2);
        link(&mut giver, hub, other);
    }
    let of = |of: &Partitions| of.footprints().map(|(_, bytes)| bytes).sum::<u64>();
    let whole = of(&giver);
    giver.cut(Vgp::new(4)).unwrap();
    let sides: Vec<Tract> = giver.held().collect();
    for side in &sides {
        assert_eq!(giver.write(side.first(), 2_000), Ok(Writing::On));
    }
    assert!(of(&giver) * 2 < whole * 3, "neither side counts the other");
    assert_eq!(
        giver.digests(Vgp::new(0)..=Vgp::new(100)),
        None,
        "it does not go before it is written"
    );

    let mut taker = Partitions::default();
    for chunk in chunks(&giver) {
        let _staged = taker.stage(&chunk).unwrap();
    }
    assert!(taker.can_land());
    let mut landed = taker.clone();
    landed.land();
    assert_eq!(landed, giver);
    assert!(landed.writing().eq(sides.iter().copied()));
    // Each of the memories is needed.
    let all = chunks(&giver);
    let sheet = |chunk: &[u8]| (chunk[0], chunk[8]);
    for layer in 0..3 {
        let mut fewer = Partitions::default();
        for chunk in all.iter().filter(|chunk| sheet(chunk) != (0, layer)) {
            let _staged = fewer.stage(chunk).unwrap();
        }
        assert!(!fewer.can_land(), "without {layer}");
        fewer.land();
        assert!(fewer.held().eq([sides[1]]), "the other alone");
        let some = all.iter().filter(|chunk| sheet(chunk) != (0, layer));
        let came: Vec<_> = some.cloned().collect();
        let came = assembled(&came).map(|(_, is_whole)| is_whole);
        assert_ne!(came, Ok(true), "without {layer}");
    }
}
