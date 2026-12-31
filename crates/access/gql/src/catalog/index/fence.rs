//! What someone who sees only some of a label's vertices looks for in an index.
//!
//! An index has the hidden among the seen: how long a look into it takes tells
//! how many have a value, whoever may know of them. But where what is seen is
//! what has some values under the first properties of an index, those entries
//! lie together, and among them the others by the properties that follow. To
//! whoever sees these it is an index by the latter alone, of what they see:
//! no look into it comes by anything else.

use std::collections::{BTreeMap, BTreeSet};

use lara_graph::NodeLabel;

use super::entry::{Shelf, Stretch};
use super::readable::Readable;
use super::{Index, IndexId};
use crate::catalog::index::by::{By, Sorted};
use crate::catalog::mark::Mark;
use crate::catalog::permit::condition::{Comparison, Kept};
use crate::catalog::permit::rule::Rule;
use crate::catalog::permit::visible::Visible;

/// Among how many runs of entries someone's may lie at most.
const MOST: usize = 64;

/// An entry of an index: its key, and what it keeps.
type Entry = (Vec<u8>, Vec<u8>);

/// Some entries of an index that lie together, all of them of what is seen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Fence {
    shelf: Shelf,
    /// Where all of them lie.
    all: Stretch,
}

impl Fence {
    /// All of `shelf`.
    fn of(shelf: Shelf) -> Option<Self> {
        let all = shelf.all()?;
        Some(Self { shelf, all })
    }
}

/// The runs of entries that some indexes are made of.
pub(crate) type Fences = BTreeMap<IndexId, Vec<Fence>>;

/// Of what an index is made that only someone has who sees some of a label.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Made<'f> {
    index: &'f Index,
    id: IndexId,
    of: &'f [Fence],
}

impl<'f> Made<'f> {
    /// Of what `index`, which is `id`, is made as `fences` say; `None` where it is
    /// one of the graph.
    pub(crate) fn of(fences: &'f Fences, (id, index): (IndexId, &'f Index)) -> Option<Self> {
        let of = fences.get(&id)?;
        Some(Self { index, id, of })
    }

    /// Where what lies in `stretch` of it lies in the graph, one for each part.
    pub(crate) fn parts(self, stretch: &Stretch) -> impl Iterator<Item = Stretch> + use<'f> {
        let own = Shelf::whole(self.id);
        let [start, end] =
            [&stretch.start, &stretch.end].map(|key| own.rest(key).map(<[u8]>::to_vec));
        self.of.iter().map(move |fence| {
            let there = |rest: &Option<Vec<u8>>, or: &Vec<u8>| {
                let key = rest.as_ref().map(|rest| fence.shelf.key(rest));
                key.unwrap_or_else(|| or.clone())
            };
            Stretch {
                start: there(&start, &fence.all.start),
                end: there(&end, &fence.all.end),
            }
        })
    }

    /// The entries of it that are those of `parts`, each the entries of one, in
    /// the order of its own keys. What is seen for two reasons is there once.
    pub(crate) fn joined(self, parts: impl Iterator<Item = Vec<Entry>>) -> Vec<Entry> {
        let own = Shelf::whole(self.id);
        let mut met = BTreeSet::new();
        let mut all = Vec::new();
        for (fence, part) in self.of.iter().zip(parts) {
            all.extend(part.into_iter().filter_map(|(key, value)| {
                let is_new = met.insert(self.index.vertex(&key, &value)?);
                let key = own.key(fence.shelf.rest(&key)?);
                is_new.then_some((key, value))
            }));
        }
        all.sort_unstable();
        all
    }
}

/// How an index tells of all that a rule is of.
struct Way {
    /// What it goes by among those.
    rest: Vec<Sorted>,
    since: Mark,
    fences: Vec<Fence>,
}

impl Way {
    /// That of `index`; `None` where others lie among them.
    fn of(index: &Readable, rule: &Rule) -> Option<Self> {
        if rule.lead().is_some() || rule.ends().iter().any(Option::is_some) {
            return None;
        }
        let mut wanted = BTreeMap::new();
        for fact in rule.own() {
            let is_equal = fact.comparison() == Comparison::Equal;
            let before = wanted.insert(fact.property(), fact.any());
            if !is_equal || before.is_some() {
                return None;
            }
        }
        let plain = index.plain()?;
        let (first, rest) = plain.sorted().split_at_checked(wanted.len())?;
        let mut fences = vec![index.shelf(None)];
        for by in first {
            let any: &[Kept] = wanted.get(&by.part)?;
            let count = fences.len().checked_mul(any.len())?;
            if count > MOST {
                return None;
            }
            let with = fences.iter().flat_map(|shelf| {
                let any = any.iter();
                any.map(|kept| shelf.clone().alike(&[kept.value()]))
            });
            fences = with.collect::<Option<_>>()?;
        }
        Some(Self {
            rest: rest.to_vec(),
            since: index.since(),
            fences: fences.into_iter().map(Fence::of).collect::<Option<_>>()?,
        })
    }

    /// Whether it goes by `by` first.
    fn begins(&self, by: &[Sorted]) -> bool {
        let first = self.rest.iter().map(|sorted| sorted.part);
        let by = by.iter().map(|sorted| sorted.part);
        self.rest.len() >= by.len() && first.zip(by).all(|(one, other)| one == other)
    }
}

/// The indexes that only whoever sees what is `visible` has of the vertices with
/// `label`, some of which are hidden, where all there are of these are `indexes`;
/// and of what each is made.
pub(super) fn made(
    indexes: &[Readable],
    visible: &Visible,
    label: NodeLabel,
) -> Vec<(Index, Vec<Fence>)> {
    let rules = visible.node_rules(label).filter_map(|id| visible.rule(id));
    let ways = rules.map(|rule| -> Vec<Way> {
        let ways = indexes.iter().filter_map(|index| Way::of(index, rule));
        ways.collect()
    });
    let ways: Vec<_> = ways.collect();
    let Some((first, others)) = ways.split_first() else {
        return Vec::new();
    };
    let mut made: Vec<(Index, Vec<Fence>)> = Vec::new();
    for way in first {
        let shown = way.rest.iter();
        let shown = shown.take_while(|by| visible.nodes_show(label, by.part));
        let shown = shown.count();
        // By as many as there is a way for each of the rules by.
        let longest = (1..=shown).rev().find_map(|count| {
            let by = way.rest.get(..count)?;
            let like = others.iter();
            let like = like.map(|other| other.iter().find(|one| one.begins(by)));
            let like = like.collect::<Option<Vec<_>>>()?;
            Some((By::new(by.iter().copied()).ok()?, like))
        });
        let Some((by, like)) = longest else { continue };
        if made
            .iter()
            .any(|(index, _)| index.by().is_as(&by.clone().into()))
        {
            continue;
        }
        let all = || std::iter::once(way).chain(like.iter().copied());
        let since = all().fold(way.since, |since, one| since.max(one.since));
        let fences = all().flat_map(|one| one.fences.iter().cloned());
        made.push((Index::fenced((label, by), since), fences.collect()));
    }
    made
}

#[cfg(test)]
mod tests {
    use leaph_gql::Value;
    use oleaph_codec::Reader;

    use super::{Fence, Fences, Made};
    use crate::catalog::index::by::{By, Sorted};
    use crate::catalog::index::entry::{Shelf, Stretch};
    use crate::catalog::index::{Carriers, Indexes, Phase, Sharing};
    use crate::catalog::name::Name;
    use crate::catalog::permit::condition::{Comparison, Heading, Leg, Proviso, Test, Trail};
    use crate::catalog::permit::{Allowed, Extent, Permit, Right, Selected};
    use crate::catalog::{Catalog, Named};

    fn name(text: &str) -> Name {
        Name::new(text).unwrap()
    }

    /// What is seen where a property compares so with one of some numbers.
    type Cond<'c> = &'c [(&'c str, Comparison, &'c [i64])];

    /// By what indexes are, what shows notes, what is read of them, and by what
    /// those are that only one who sees these has, with how many runs.
    type Case<'c> = (
        &'c [&'c [&'c str]],
        &'c [Cond<'c>],
        &'c [&'c str],
        Vec<(Vec<String>, usize)>,
    );

    /// Notes with one index by each of `indexes`.
    fn notes(indexes: &[(&[&str], Sharing)]) -> Catalog {
        let names = ["owner", "open", "no", "id"].map(|property| Named::Property(name(property)));
        let catalog = Catalog::default().learn(&names).unwrap();
        let catalog = catalog.learn([&Named::NodeLabel(name("note"))]).unwrap();
        let note = catalog.node_label(&name("note")).unwrap();
        indexes.iter().fold(catalog, |catalog, (by, sharing)| {
            let property = |called: &&str| catalog.property(&name(called)).unwrap();
            let by: By = By::new(by.iter().map(property).map(Sorted::from)).unwrap();
            let called = name(&format!("i{}", catalog.indexes().iter().count()));
            let (building, id) = catalog.index(&called, (note, by), *sharing).unwrap();
            building.advance(id, Phase::Ready).unwrap()
        })
    }

    /// Who sees the notes of which one of `conds` is so, and `read` of them.
    fn allowed(conds: &[Cond<'_>], read: &[&str]) -> Allowed {
        let of = || Selected::Nodes(name("note"));
        let see = conds.iter().map(|cond| {
            let tests = cond.iter().map(|(property, comparison, any)| {
                let any: Vec<_> = any.iter().copied().map(Value::Int64).collect();
                Test::any(name(property), *comparison, &any).unwrap()
            });
            let so = Proviso::new(tests.collect(), None).unwrap();
            Permit::new(of(), Right::See).when(so).unwrap()
        });
        let read = read.iter().map(|property| {
            let property = Extent::Property(name(property));
            Permit::new(of(), Right::Read(property))
        });
        see.chain(read).collect()
    }

    /// What `catalog` has for them alone.
    fn seen(catalog: &Catalog, allowed: &Allowed) -> (Catalog, Fences) {
        let visible = catalog.visible(allowed);
        catalog.seen(&visible, None).fenced(catalog, &visible)
    }

    /// By what those are that only they have, and of how many runs each is.
    fn told(catalog: &Catalog, allowed: &Allowed) -> Vec<(Vec<String>, usize)> {
        let (seen, fences) = seen(catalog, allowed);
        let told = fences.iter().map(|(id, of)| {
            let by = seen.indexes().get(*id).unwrap().plain().unwrap();
            let called = by.sorted().iter().map(|sorted| {
                let named = catalog.property_name(sorted.part);
                named.unwrap().to_string()
            });
            (called.collect(), of.len())
        });
        told.collect()
    }

    const EQUAL: Comparison = Comparison::Equal;
    const MANY: Sharing = Sharing::Many;
    const ALL: &[&str] = &["owner", "open", "no", "id"];

    #[test]
    fn an_index_that_begins_with_what_is_so_is_one_of_what_is_left() {
        let own: Cond<'_> = &[("owner", EQUAL, &[1])];
        let open: Cond<'_> = &[("open", EQUAL, &[1])];
        let by_owner: &[&str] = &["owner", "no", "id"];
        let by_open: &[&str] = &["open", "no"];
        let some = |by: &[&str], count| vec![(by.iter().map(ToString::to_string).collect(), count)];
        let several: Vec<i64> = (0..65).collect();
        let few = several.split_last().unwrap().1;
        let cases: [Case<'_>; 14] = [
            (&[by_owner], &[own], ALL, some(&["no", "id"], 1)),
            (&[by_owner], &[own], &["no"], some(&["no"], 1)),
            (&[by_owner], &[own], &["id"], vec![]),
            (&[by_owner], &[open], ALL, vec![]),
            (&[by_owner], &[own, open], ALL, vec![]),
            (&[by_owner, by_open], &[own, open], ALL, some(&["no"], 2)),
            (&[by_open, by_owner], &[own, open], ALL, some(&["no"], 2)),
            (&[&["owner"]], &[own], ALL, vec![]),
            (
                &[by_owner, &["owner", "no"]],
                &[own],
                &["no"],
                some(&["no"], 1),
            ),
            (
                &[&["open", "owner", "no"]],
                &[&[("owner", EQUAL, &[1, 2]), ("open", EQUAL, &[3, 4, 5])]],
                ALL,
                some(&["no"], 6),
            ),
            (
                &[by_owner],
                &[&[("owner", Comparison::Less, &[1])]],
                ALL,
                vec![],
            ),
            (
                &[by_owner],
                &[&[("owner", EQUAL, &[1]), ("owner", EQUAL, &[2])]],
                ALL,
                vec![],
            ),
            (
                &[by_owner],
                &[&[("owner", EQUAL, few)]],
                ALL,
                some(&["no", "id"], 64),
            ),
            (&[by_owner], &[&[("owner", EQUAL, &several)]], ALL, vec![]),
        ];
        for (indexes, conds, read, wanted) in cases {
            let indexes: Vec<_> = indexes.iter().map(|by| (*by, MANY)).collect();
            let found = told(&notes(&indexes), &allowed(conds, read));
            assert_eq!(found, wanted, "{indexes:?} {conds:?} {read:?}");
        }
    }

    #[test]
    fn what_edges_must_lead_to_lies_together_in_none() {
        let catalog = notes(&[(&["owner", "no"], MANY)]);
        let is_one = |property| Test::new(name(property), EQUAL, &Value::Int64(1)).unwrap();
        let leg = Leg {
            edge: name("OF"),
            heading: Heading::Onward,
            to: name("note"),
        };
        let catalog = catalog
            .learn([&Named::EdgeLabel(leg.edge.clone())])
            .unwrap();
        let trail = Trail::new(vec![leg], vec![is_one("open")]).unwrap();
        for (leading, count) in [(None, 1), (Some(trail), 0)] {
            let so = Proviso::new(vec![is_one("owner")], leading).unwrap();
            let mut allowed = allowed(&[], ALL);
            let see = Permit::new(Selected::Nodes(name("note")), Right::See);
            let _new = allowed.allow(see.when(so).unwrap());
            assert_eq!(told(&catalog, &allowed).len(), count, "{allowed:?}");
        }
    }

    #[test]
    fn whoever_sees_all_has_the_indexes_that_there_are() {
        let catalog = notes(&[(&["owner", "no"], MANY)]);
        let mut allowed = allowed(&[&[("owner", EQUAL, &[1])]], ALL);
        assert_eq!(told(&catalog, &allowed).len(), 1);
        let _new = allowed.allow(Permit::new(Selected::Nodes(name("note")), Right::See));
        assert_eq!(told(&catalog, &allowed), []);
    }

    #[test]
    fn it_is_kept_as_bytes_and_read_in_place_of_a_unique_one() {
        let catalog = notes(&[(&["no"], Sharing::One), (&["owner", "no"], MANY)]);
        let note = catalog.node_label(&name("note")).unwrap();
        let read = |allowed| {
            let (seen, fences) = seen(&catalog, &allowed);
            let mut bytes = Vec::new();
            seen.indexes().encode(&mut bytes).unwrap();
            let mut reader = Reader::new(&bytes);
            assert_eq!(Indexes::decode(&mut reader).as_ref(), Ok(seen.indexes()));
            assert_eq!(reader.finish(), Ok(()), "all of it");
            let read = seen.readable(note).map(|index| index.shelf(None));
            let own = fences.keys().map(|id| Shelf::whole(*id));
            (read.collect::<Vec<_>>(), own.collect::<Vec<_>>())
        };
        let own = read(allowed(&[&[("owner", EQUAL, &[1])]], ALL));
        assert_eq!((own.0.len(), &own.0), (1, &own.1));
        let open = read(allowed(&[&[("open", EQUAL, &[1])]], ALL));
        assert_eq!((open.0.len(), open.1.len()), (1, 0), "the unique one");
    }

    #[test]
    fn a_part_of_it_lies_in_each_that_it_is_made_of() {
        let catalog = notes(&[(&["owner", "no"], MANY)]);
        let whole = catalog.indexes().iter().next().unwrap().0;
        let (seen, fences) = seen(&catalog, &allowed(&[&[("owner", EQUAL, &[1, 2])]], ALL));
        let id = *fences.keys().next().unwrap();
        let index = seen.indexes().get(id).unwrap();
        assert!(matches!(index.carriers(), Carriers::Nodes(_)));
        assert!(Made::of(&fences, (whole, index)).is_none(), "of the graph");
        let made = Made::of(&fences, (id, index)).unwrap();
        let shelf = |of, values: &[i64]| {
            let values: Vec<_> = values.iter().copied().map(Value::Int64).collect();
            Shelf::whole(of).alike(&values).unwrap()
        };
        let parts = |stretch: Option<Stretch>| made.parts(&stretch.unwrap()).collect::<Vec<_>>();
        let of = |rest: &[i64]| {
            [1, 2].map(|owner| shelf(whole, &[&[owner], rest].concat()).all().unwrap())
        };
        assert_eq!(parts(shelf(id, &[]).all()), of(&[]));
        assert_eq!(parts(shelf(id, &[7]).all()), of(&[7]));
        let nulls = [1, 2].map(|owner| shelf(whole, &[owner]).nulls().unwrap());
        assert_eq!(parts(shelf(id, &[]).nulls()), nulls);
        assert_eq!(fences.get(&id).map(Vec::<Fence>::len), Some(2));
    }
}
