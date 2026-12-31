//! The pages of a chunk that another cut of it before has not, for whoever
//! keeps that one.
//!
//! ```text
//! patch = head of the chunk | pages u32 | (place u32 | page)*
//! ```
//!
//! The head is that of the chunk as it is now, and `place` a page's place
//! among those of the chunk.

use oleaph_codec::{DecodeError, Reader};

use crate::partitions::Partitions;
use crate::partitions::chunks::{CHUNK_PAGES, Head, Pages};
use crate::partitions::memory::PAGE;
use crate::roots::chunks::Prints;

/// What makes the chunk that `prints.1` are of the one that `prints.0` are of,
/// which is cut from `graph`: `None` when `graph` has no such chunk.
#[must_use]
pub fn patch((now, base): (&Prints, &Prints), graph: &Partitions) -> Option<Vec<u8>> {
    let (head, memory) = graph.head_from(now.from())?;
    let places: Vec<u32> = now.places(base).collect();
    let mut patch = Vec::new();
    head.encode(&mut patch);
    patch.extend_from_slice(&u32::try_from(places.len()).ok()?.to_le_bytes());
    for place in places {
        let page = now.from().page().checked_add(place)?;
        patch.extend_from_slice(&place.to_le_bytes());
        patch.extend_from_slice(&memory.glance(usize::try_from(page).ok()?)?);
    }
    Some(patch)
}

/// The chunk that `patches` make of `base`, each of what the one before it
/// makes.
///
/// Whether it is the one that was cut, its [name](Prints::name) tells.
///
/// # Errors
///
/// When `base` is no chunk, or a patch none of one that begins as it does.
pub fn patched<'a>(
    base: &'a [u8],
    patches: impl IntoIterator<Item = &'a [u8]>,
) -> Result<Vec<u8>, DecodeError> {
    let read = Pages::read(base)?;
    let mut pages: Vec<Option<&[u8]>> = read.each().map(|(_, page)| Some(page)).collect();
    let mut last = None;
    for patch in patches {
        let mut reader = Reader::new(patch);
        let head = Head::decode(&mut reader)?;
        if head.from() != read.from() || head.count() > CHUNK_PAGES {
            return Err(DecodeError::Invalid);
        }
        let count = usize::try_from(head.count()).map_err(|_| DecodeError::Invalid)?;
        pages.resize(count, None);
        for _ in 0..reader.read::<u32>()? {
            let place = usize::try_from(reader.read::<u32>()?).map_err(|_| DecodeError::Invalid)?;
            let page = pages.get_mut(place).ok_or(DecodeError::Invalid)?;
            *page = Some(reader.take(PAGE)?);
        }
        reader.finish()?;
        last = Some(head);
    }
    let Some(head) = last else {
        return Ok(base.to_vec());
    };
    let mut chunk = Vec::new();
    head.encode(&mut chunk);
    for page in pages {
        chunk.extend_from_slice(page.ok_or(DecodeError::Truncated)?);
    }
    Ok(chunk)
}

#[cfg(test)]
mod tests {
    use lara_graph::{EdgeLabel, NodeId};
    use proptest::prelude::*;

    use super::*;
    use crate::change::Change;
    use crate::id::{Ends, GlobalVertexId, Vgp};
    use crate::partitions::memory::PAGE;
    use crate::roots::{Listed, Roots};

    const VGP: Vgp = Vgp::new(3);

    /// Adds `count` vertices, each with an edge from the first.
    fn grow(graph: &mut Partitions, count: u32) {
        for _ in 0..count {
            let labels = Vec::new();
            let added = graph.apply(&Change::AddNode { vgp: VGP, labels });
            assert!(added.is_ok(), "{added:?}");
            link(graph, 0, 0);
        }
    }

    /// Adds an edge between two vertices, if they are there.
    fn link(graph: &mut Partitions, from: u32, to: u32) {
        let [from, to] = [from, to].map(|node| GlobalVertexId::new(VGP, NodeId::new(node)));
        let _linked = graph.apply(&Change::AddEdge(Ends::new(from, EdgeLabel::new(0), to)));
    }

    /// Each chunk of `graph`, whose trees are `roots`, with its prints.
    fn printed(roots: &mut Roots, graph: &Partitions) -> Vec<(Listed, Prints, Vec<u8>)> {
        roots.update(graph, [VGP]);
        let list = roots.printed(graph).into_iter();
        let each = list.map(|(listed, prints)| {
            let chunk = graph.chunk_from(listed.from()).unwrap();
            (listed, prints, chunk)
        });
        each.collect()
    }

    #[test]
    fn a_patch_has_the_pages_that_changed_alone() {
        let mut graph = Partitions::default();
        grow(&mut graph, 2_000);
        let mut roots = Roots::default();
        let before = printed(&mut roots, &graph);
        link(&mut graph, 7, 9);
        let after = printed(&mut roots, &graph);
        assert_eq!(before.len(), after.len(), "it did not grow");
        let mut pages = 0;
        for ((_, base, chunk), (listed, prints, now)) in before.iter().zip(&after) {
            let made = patch((prints, base), &graph).unwrap();
            let changed = chunk.chunks(PAGE).zip(now.chunks(PAGE));
            let most = changed.filter(|(then, page)| then != page).count() + 1;
            assert!(made.len() <= 25 + most * (PAGE + 4), "{}", made.len());
            pages += (made.len() - 25).div_euclid(PAGE);
            assert_eq!(patched(chunk, [made.as_slice()]).as_ref(), Ok(now));
            assert_eq!(prints.name(), Some(listed.name()));
        }
        assert!((1..20).contains(&pages), "{pages} changed");
    }

    #[test]
    fn a_patch_of_another_chunk_or_cut_short_is_refused() {
        let mut graph = Partitions::default();
        grow(&mut graph, 1);
        let mut roots = Roots::default();
        let before = printed(&mut roots, &graph);
        grow(&mut graph, 20_000);
        let after = printed(&mut roots, &graph);
        let (_, base, chunk) = &before[0];
        let made = patch((&after[0].1, base), &graph).unwrap();
        assert_eq!(
            patched(chunk, [made.as_slice()]).as_ref(),
            Ok(&after[0].2),
            "it grew"
        );
        assert_eq!(
            patched(chunk, [&made[..made.len() - 1]]),
            Err(DecodeError::Truncated)
        );
        let longer = [made.as_slice(), &[0]].concat();
        assert!(patched(chunk, [longer.as_slice()]).is_err());
        let next = patch((&after[1].1, &after[1].1), &graph).unwrap();
        assert_eq!(
            patched(chunk, [next.as_slice()]),
            Err(DecodeError::Invalid),
            "another"
        );
        // One of no page: the chunk has more than the base.
        let none = patch((&after[0].1, &after[0].1), &graph).unwrap();
        assert_eq!(
            patched(chunk, [none.as_slice()]),
            Err(DecodeError::Truncated)
        );
        let mut past = made;
        past[25..29].copy_from_slice(&256_u32.to_le_bytes());
        assert_eq!(
            patched(chunk, [past.as_slice()]),
            Err(DecodeError::Invalid),
            "past it"
        );
        assert!(Prints::of(&chunk[1..]).is_none());
        assert_eq!(patch((&after[1].1, base), &Partitions::default()), None);
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(16))]

        #[test]
        fn patches_make_the_chunk_of_the_one_before(
            sizes in proptest::collection::vec(1_u32..3_000, 2..4),
        ) {
            let mut graph = Partitions::default();
            let mut roots = Roots::default();
            grow(&mut graph, 1);
            let first = printed(&mut roots, &graph);
            let mut before = first.clone();
            let mut patches = vec![Vec::new(); first.len()];
            for size in sizes {
                grow(&mut graph, size);
                let after = printed(&mut roots, &graph);
                for ((_, base, chunk), (listed, prints, now)) in before.iter().zip(&after) {
                    let made = patch((prints, base), &graph).unwrap();
                    let whole = patched(chunk, [made.as_slice()]).unwrap();
                    prop_assert_eq!(&whole, now);
                    prop_assert!(listed.is(&whole));
                    prop_assert_eq!(&Prints::of(&whole).unwrap(), prints);
                }
                for (((_, _, chunk), made), at) in first.iter().zip(&mut patches).zip(0..) {
                    let from = before[at].1.from();
                    let now = after.iter().find(|(_, prints, _)| prints.from() == from);
                    let (_, prints, now) = now.unwrap();
                    made.push(patch((prints, &before[at].1), &graph).unwrap());
                    let all = patched(chunk, made.iter().map(Vec::as_slice));
                    prop_assert_eq!(all.as_ref(), Ok(now), "all of them, in order");
                }
                before = after;
            }
        }
    }

    #[test]
    fn no_patch_at_all_makes_the_chunk_itself() {
        let mut graph = Partitions::default();
        grow(&mut graph, 1);
        let chunks = printed(&mut Roots::default(), &graph);
        let (_, _, chunk) = &chunks[0];
        assert_eq!(patched(chunk, []).as_ref(), Ok(chunk));
        assert!(patched(&chunk[1..], []).is_err());
    }
}
