//! What a query's changes do to the indexes, and whether the query knew
//! which there are (`specs/indexes`).

use std::collections::{BTreeMap, BTreeSet};

use oleaph_codec::DecodeError;

use super::{Link, Numbers, mark, numbered};
use crate::catalog::index::Sharing;
use crate::catalog::index::entry::{Doubled, Place};
use crate::catalog::layout::Numbered;
use crate::catalog::mark::Mark;
use crate::run::facts::changed::{Changes, Revised};

/// Why an index cannot have what changes give it.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Unkept {
    /// There are other indexes than the changes keep.
    #[error("the indexes changed")]
    Outdated,
    /// Another vertex or edge has a value that only one may.
    #[error("another has this value, and only one may")]
    Taken(Doubled),
    /// What a partition keeps for its mark is none.
    #[error("a mark does not decode: {0}")]
    Malformed(#[from] DecodeError),
}

/// What the shards hold under some keys.
pub type Held = BTreeMap<Vec<u8>, Option<Vec<u8>>>;

/// An entry: how many may have its value, its key, and what it keeps.
type Entry = (Sharing, Vec<u8>, Vec<u8>);

/// The entries that changes take and add, and the marks of the partitions
/// whose vertices they change.
#[derive(Debug)]
pub struct Indexed {
    marks: BTreeSet<Vec<u8>>,
    /// The mark of the indexes that the changes keep.
    mark: Mark,
    lost: Vec<Entry>,
    gained: Vec<Entry>,
}

impl Indexed {
    /// Those of `changes`, the vertices they add numbered as in `numbers` and
    /// the edges being `links`.
    pub(super) fn of(changes: &Changes, numbers: &Numbers, links: &[Link<'_>]) -> Self {
        let added = changes.added.iter();
        let added = added.map(|added| numbered(added.vertex, numbers));
        let rewritten = changes.rewritten.iter().map(|rewritten| rewritten.vertex);
        let vertices = added
            .chain(rewritten)
            .chain(changes.removed.iter().copied());
        let mut indexed = Self {
            marks: vertices
                .filter_map(mark)
                .chain(changes.marked.iter().copied().map(Mark::key))
                // An edge may be of a table, whatever it has, and who knows
                // only an older one is to hear so at either end.
                .chain(links.iter().flat_map(Link::marks))
                .collect(),
            mark: changes.mark,
            lost: Vec::new(),
            gained: Vec::new(),
        };
        for moved in &changes.moved {
            let vertex = numbered(moved.vertex, numbers);
            let entries = |places| entries(places, |place| place.entry(vertex));
            indexed.lost.extend(entries(&moved.upkeep.lost));
            indexed.gained.extend(entries(&moved.upkeep.gained));
        }
        for (edge, gained) in links.iter().filter_map(Link::gains) {
            indexed.turn(edge, &[], gained);
        }
        for unlinked in &changes.unlinked {
            if let Some(edge) = unlinked.edge.numbered() {
                indexed.turn(edge, &unlinked.lost, &[]);
            }
        }
        for Revised { edge, upkeep, .. } in &changes.revised {
            indexed.turn(*edge, &upkeep.lost, &upkeep.gained);
        }
        for (edge, place) in &changes.entered {
            indexed.turn(*edge, &[], std::slice::from_ref(place));
        }
        indexed
    }

    /// Takes the entries of `edge` in `lost`, and adds those in `gained`.
    fn turn(&mut self, edge: Numbered, lost: &[Place], gained: &[Place]) {
        self.marks.extend(mark(edge.ends.from()));
        let entries = |places| entries(places, |place| place.edge_entry(edge));
        self.lost.extend(entries(lost));
        self.gained.extend(entries(gained));
    }

    /// The keys whose values tell whether the changes may be made: those of
    /// the marks, and of entries that another may have.
    #[must_use]
    pub fn doubted(&self) -> Vec<Vec<u8>> {
        let entries = self.lost.iter().chain(&self.gained);
        let single = entries.filter(|(sharing, ..)| *sharing == Sharing::One);
        let single = single.map(|(_, key, _)| key.clone());
        let keys: BTreeSet<_> = self.marks.iter().cloned().chain(single).collect();
        keys.into_iter().collect()
    }

    /// The keys of all entries.
    pub fn touched(&self) -> impl Iterator<Item = Vec<u8>> {
        let entries = self.lost.iter().chain(&self.gained);
        entries.map(|(_, key, _)| key.clone())
    }

    /// Whether the changes are the first of a partition, where the keys in
    /// doubt are `held` so. Nothing there tells who knows less: whoever makes
    /// them reads the catalog of the space for [`Indexed::writes`], and has
    /// them be made only while it stays so.
    #[must_use]
    pub fn opens(&self, held: &Held) -> bool {
        let mut marks = self.marks.iter();
        marks.any(|key| held.get(key).is_none_or(Option::is_none))
    }

    /// What is to be written where the keys in doubt are `held` so, and the
    /// catalog of the space has the mark `newest`, if that was read.
    ///
    /// # Errors
    ///
    /// [`Unkept::Outdated`] when there are newer indexes than the changes
    /// keep, as a mark says, or `newest` of a partition that has none, and
    /// [`Unkept::Taken`] when a value that only one may have is another's.
    pub fn writes(self, held: &Held, newest: Option<Mark>) -> Result<Held, Unkept> {
        let holds = |key: &Vec<u8>| held.get(key).and_then(Option::as_ref);
        let mut writes = BTreeMap::new();
        for key in self.marks {
            let kept = holds(&key).map(|kept| Mark::decode(Some(kept)));
            let kept = kept.transpose()?;
            if kept.or(newest).is_none_or(|mark| mark > self.mark) {
                return Err(Unkept::Outdated);
            }
            if kept.is_none_or(|mark| mark < self.mark) {
                let _none = writes.insert(key, Some(self.mark.encode()));
            }
        }
        for (sharing, key, value) in self.lost {
            // While an index is being built, a value may still be another's.
            if sharing == Sharing::Many || holds(&key) == Some(&value) {
                let _none = writes.insert(key, None);
            }
        }
        for (sharing, key, value) in self.gained {
            let is_free = sharing == Sharing::Many
                || writes.contains_key(&key)
                || holds(&key).is_none_or(|other| *other == value);
            if !is_free {
                return Err(Unkept::Taken(Doubled::at(key)));
            }
            let _lost = writes.insert(key, Some(value));
        }
        Ok(writes)
    }
}

/// What `entry` says is in each of `places`.
fn entries(places: &[Place], entry: impl Fn(&Place) -> (Vec<u8>, Vec<u8>)) -> Vec<Entry> {
    let entries = places.iter().map(|place| {
        let (key, value) = entry(place);
        (place.sharing(), key, value)
    });
    entries.collect()
}

#[cfg(test)]
mod tests {
    use crate::Sharing::{Many, One};
    use crate::{Catalog, Changes, Mark, Name, Named, Phase, Sharing};
    use lara_graph::NodeId;
    use oleaph_data::PropertyId;
    use oleaph_graph::{GlobalVertexId, Vgp};

    use super::{Doubled, Entry, Held, Indexed, Numbers, Unkept};

    /// The marks of three catalogs, the older the first.
    fn marks() -> [Mark; 3] {
        let person = Named::NodeLabel(Name::new("Person").unwrap());
        let catalog = Catalog::default().learn([&person]).unwrap();
        let label = catalog.node_label(&Name::new("Person").unwrap()).unwrap();
        let of = (label, PropertyId::new(1));
        let (building, id) = catalog.index(&Name::new("i").unwrap(), of, Many).unwrap();
        let ready = building.advance(id, Phase::Ready).unwrap();
        [&catalog, &building, &ready].map(Catalog::mark)
    }

    fn entry(sharing: Sharing, key: &str, value: &str) -> Entry {
        (sharing, key.into(), value.into())
    }

    /// Changes by the second of [`marks`] that take the entries `lost` and
    /// add `gained`.
    fn indexed(lost: &[Entry], gained: &[Entry]) -> Indexed {
        let changes = Changes::marking(marks()[1], [Vgp::new(3)]);
        Indexed {
            lost: lost.to_vec(),
            gained: gained.to_vec(),
            ..Indexed::of(&changes, &Numbers::new(), &[])
        }
    }

    fn held(entries: &[(&str, &str)]) -> Held {
        let entries = entries.iter();
        let mark = (Mark::key(Vgp::new(3)), Some(marks()[1].encode()));
        let entries = entries.map(|(key, value)| ((*key).into(), Some((*value).into())));
        entries.chain([mark]).collect()
    }

    fn written(writes: &[(&str, Option<&str>)]) -> Held {
        let writes = writes.iter();
        writes
            .map(|(key, value)| ((*key).into(), value.map(Into::into)))
            .collect()
    }

    #[test]
    fn a_partition_is_marked_by_whoever_knows_more_and_refuses_who_knows_less() {
        let key = Mark::key(Vgp::new(3));
        let [old, mine, new] = marks();
        let writes = |mark: Option<Mark>| {
            let held = Held::from([(key.clone(), mark.map(Mark::encode))]);
            indexed(&[], &[]).writes(&held, Some(old))
        };
        let raised = Ok(Held::from([(key.clone(), Some(mine.encode()))]));
        assert_eq!(writes(None), raised);
        assert_eq!(writes(Some(old)), raised);
        assert_eq!(writes(Some(mine)), Ok(Held::new()));
        assert_eq!(writes(Some(new)), Err(Unkept::Outdated));
        let first = |newest| {
            let held = Held::from([(key.clone(), None)]);
            assert!(indexed(&[], &[]).opens(&held));
            indexed(&[], &[]).writes(&held, newest)
        };
        assert_eq!(first(Some(mine)), raised, "the first, by the newest");
        assert_eq!(first(Some(new)), Err(Unkept::Outdated), "by an older");
        assert_eq!(first(None), Err(Unkept::Outdated), "by who knows which");
        let marked = Held::from([(key.clone(), Some(old.encode()))]);
        assert!(!indexed(&[], &[]).opens(&marked));
        assert!(indexed(&[], &[]).opens(&Held::new()));
        assert_eq!(indexed(&[], &[]).writes(&marked, None), raised);
        let garbled = Held::from([(key, Some(b"garbled".to_vec()))]);
        let read = indexed(&[], &[]).writes(&garbled, None);
        assert!(matches!(read, Err(Unkept::Malformed(_))), "{read:?}");
    }

    #[test]
    fn the_partition_of_each_vertex_that_changes_is_marked() {
        let mut changes = Changes::marking(marks()[1], [Vgp::new(3)]);
        changes.removed = vec![GlobalVertexId::new(Vgp::new(9), NodeId::new(1))];
        let indexed = Indexed::of(&changes, &Numbers::new(), &[]);
        let marked = [3, 9].map(|vgp| Mark::key(Vgp::new(vgp)));
        assert_eq!(indexed.doubted(), marked);
    }

    #[test]
    fn only_an_entry_that_another_may_have_is_in_doubt() {
        let lost = [entry(Many, "a", ""), entry(One, "b", "me")];
        let gained = [entry(One, "c", "me"), entry(Many, "d", "")];
        let indexed = indexed(&lost, &gained);
        let mark = Mark::key(Vgp::new(3));
        let mut doubted = vec![b"b".to_vec(), b"c".to_vec(), mark];
        doubted.sort();
        assert_eq!(indexed.doubted(), doubted);
        let touched: Vec<_> = indexed.touched().collect();
        assert_eq!(touched, [b"a", b"b", b"c", b"d"]);
        let all = [("a", None), ("b", None), ("c", Some("me")), ("d", Some(""))];
        assert_eq!(
            indexed.writes(&held(&[("b", "me")]), None),
            Ok(written(&all))
        );
    }

    #[test]
    fn a_value_of_ones_own_is_given_if_it_is_free_or_let_go() {
        let mine = [entry(One, "a", "me")];
        let writes = |lost: &[Entry], entries| indexed(lost, &mine).writes(&held(entries), None);
        let given = Ok(written(&[("a", Some("me"))]));
        assert_eq!(writes(&[], &[]), given);
        assert_eq!(writes(&[], &[("a", "me")]), given, "it was added before");
        assert_eq!(
            writes(&[], &[("a", "you")]),
            Err(Unkept::Taken(Doubled::at(b"a".to_vec())))
        );
        let yours = [entry(One, "a", "you")];
        assert_eq!(writes(&yours, &[("a", "you")]), given, "you gave it up");
        // The index is being built, and has a third's already.
        assert_eq!(
            writes(&yours, &[("a", "third")]),
            Err(Unkept::Taken(Doubled::at(b"a".to_vec())))
        );
        let gone = indexed(&yours, &[]).writes(&held(&[("a", "third")]), None);
        assert_eq!(gone, Ok(Held::new()), "the third's stays");
    }
}
