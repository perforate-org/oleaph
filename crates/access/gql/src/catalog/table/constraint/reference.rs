//! The columns by which the rows of a table name rows of a table.

use lara_graph::NodeLabel;
use oleaph_codec::{DecodeError, Reader};
use oleaph_data::PropertyId;

use super::condition::Binds;
use crate::catalog::index::by::By;
use crate::catalog::index::{Index, Indexes, Phase, Purpose};
use crate::catalog::name::Name;
use crate::catalog::table::choice;
use crate::catalog::table::{Rows, Table, Tables};

/// What becomes of a row when the one that it names goes, or gets another key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[expect(clippy::exhaustive_enums, reason = "SQL has no others")]
pub enum Action {
    /// Nothing, so it is to name another by the time that is checked, or none.
    Refuse,
    /// Nothing, and it is not to be there.
    Restrict,
    /// The same.
    Cascade,
    /// Its columns are null.
    Null,
    /// Its columns have their defaults.
    Default,
}

/// When it is checked that the rows are there which others name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[expect(clippy::exhaustive_enums, reason = "SQL has no others")]
pub enum Checked {
    /// When a statement is over.
    Each,
    /// The same, unless a transaction says that it is to be at its end.
    EachUnlessDeferred,
    /// When a transaction is over.
    Commit,
}

/// What a reference does about changes of the rows that it names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[expect(clippy::exhaustive_structs, reason = "SQL says no more of one")]
pub struct Actions {
    /// Where one is deleted.
    pub on_delete: Action,
    /// Where one gets another key.
    pub on_update: Action,
}

/// Columns of a table that have the key of a row of some table, or a NULL
/// among them. It is by that alone that a row names another: nothing else
/// says so, and no edge.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reference {
    name: Name,
    by: By,
    to: NodeLabel,
    key: By,
    actions: Actions,
    checked: Checked,
    binds: Binds,
}

impl Reference {
    /// The one called `name`, of columns that have each what the one of `key` in
    /// its place has in the table of `to`.
    pub(crate) fn new(
        name: Name,
        by: By,
        (to, key): (NodeLabel, By),
        (actions, checked, binds): (Actions, Checked, Binds),
    ) -> Self {
        Self {
            name,
            by,
            to,
            key,
            actions,
            checked,
            binds,
        }
    }

    /// What it is called.
    #[must_use]
    pub const fn name(&self) -> &Name {
        &self.name
    }

    /// It, called `name`.
    pub(in crate::catalog::table) fn called(&self, name: Name) -> Self {
        Self {
            name,
            ..self.clone()
        }
    }

    /// It, naming rows that have the label `to`.
    pub(in crate::catalog::table) fn naming(&self, to: NodeLabel) -> Self {
        Self { to, ..self.clone() }
    }

    /// It, of the columns `by`, held against those of `key`.
    pub(in crate::catalog::table) fn over(&self, by: By, key: By) -> Self {
        Self {
            by,
            key,
            ..self.clone()
        }
    }

    /// The columns, by their properties.
    #[must_use]
    pub const fn by(&self) -> &By {
        &self.by
    }

    /// The label of the rows that they name.
    #[must_use]
    pub const fn to(&self) -> NodeLabel {
        self.to
    }

    /// The columns of those that they are held against, each in the place of the
    /// one that has the same.
    #[must_use]
    pub const fn key(&self) -> &By {
        &self.key
    }

    /// What becomes of a row when the one that it names changes.
    #[must_use]
    pub const fn actions(&self) -> Actions {
        self.actions
    }

    /// When it is checked.
    #[must_use]
    pub const fn checked(&self) -> Checked {
        self.checked
    }

    /// It, which `binds` those.
    pub(in crate::catalog::table) fn binding(&self, binds: Binds) -> Self {
        Self {
            binds,
            ..self.clone()
        }
    }

    /// The rows that keep to it.
    #[must_use]
    pub const fn binds(&self) -> Binds {
        self.binds
    }

    /// Whether it is `other`, or that before or after it came to bind all rows.
    pub(crate) fn is_as(&self, other: &Self) -> bool {
        self.binding(other.binds) == *other
    }

    /// Appends `name | by | to u16 | key | on_delete u8 | on_update u8 |
    /// checked u8 | binds u8`.
    pub(in crate::catalog::table) fn encode(&self, out: &mut Vec<u8>) -> std::io::Result<()> {
        self.name.encode(out)?;
        self.by.encode(out)?;
        out.extend_from_slice(&self.to.id().to_le_bytes());
        self.key.encode(out)?;
        out.extend([self.actions.on_delete, self.actions.on_update].map(Action::tag));
        out.push(match self.checked {
            Checked::Each => 0,
            Checked::EachUnlessDeferred => 1,
            Checked::Commit => 2,
        });
        self.binds.encode(out);
        Ok(())
    }

    /// Takes what [`Self::encode`] appended off the front of `reader`.
    pub(in crate::catalog::table) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            name: Name::decode(reader)?,
            by: By::decode(reader)?,
            to: NodeLabel::new(reader.read()?),
            key: By::decode(reader)?,
            actions: Actions {
                on_delete: Action::decode(reader)?,
                on_update: Action::decode(reader)?,
            },
            checked: choice(
                reader,
                [Checked::Each, Checked::EachUnlessDeferred, Checked::Commit],
            )?,
            binds: Binds::decode(reader)?,
        })
    }
}

impl Action {
    const fn tag(self) -> u8 {
        match self {
            Self::Refuse => 0,
            Self::Restrict => 1,
            Self::Cascade => 2,
            Self::Null => 3,
            Self::Default => 4,
        }
    }

    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let all = [
            Self::Refuse,
            Self::Restrict,
            Self::Cascade,
            Self::Null,
            Self::Default,
        ];
        choice(reader, all)
    }
}

/// `indexes`, once each is on its way out that was made for references of
/// `tables` and serves none, or none that another would not.
pub(in crate::catalog) fn serving(indexes: &Indexes, tables: &Tables) -> Indexes {
    let is_better = |other: &Index, index: &Index| {
        other.phase() == Phase::Ready
            && (other.purpose() == Purpose::Asked
                || other.by().sorted().len() > index.by().sorted().len())
    };
    let needs = |index: &Index, reference: &Reference| {
        let mut others = indexes.serving(index.carriers(), reference.by());
        index.leads(reference.by()) && !others.any(|(_, other)| is_better(other, index))
    };
    indexes.left(|index| {
        let mut references = tables.references();
        index.purpose() == Purpose::Referring
            && !references.any(|(rows, reference)| {
                rows.carriers() == index.carriers() && needs(index, reference)
            })
    })
}

/// `indexes`, once those of the table of `rows` by `property`, or all
/// without one, are on their way out. Of what never came to hold, these
/// are the ones that were made for it.
pub(in crate::catalog) fn left_by(
    (indexes, tables): (&Indexes, &Tables),
    rows: Rows,
    property: Option<PropertyId>,
) -> Indexes {
    let table = tables.get(rows);
    let goes = |index: &Index| {
        let is_for_it = || {
            let key = table.and_then(|table| table.key(index.name()));
            let since = table.map(Table::since);
            key.is_some_and(|key| key.is_seen_to(index)) && Some(index.since()) >= since
        };
        let is_new = |by| table.is_some_and(|table| table.is_new(by));
        rows.are(index.carriers())
            && property.is_none_or(|property| index.tells_of(property))
            && (!index.properties().into_iter().any(is_new) || is_for_it())
    };
    indexes.left(goes)
}

#[cfg(test)]
mod tests {
    use crate::catalog::index::by::{By, Sorted};
    use crate::catalog::index::{IndexId, Phase, Purpose, Sharing};
    use crate::catalog::table::alteration::tests::{begun, done};
    use crate::catalog::table::{Rows, Undeclared};
    use crate::catalog::{Catalog, name::Name};

    const TOWN: &str = "CREATE TABLE town (land INTEGER, no INTEGER, code INTEGER UNIQUE, \
                        PRIMARY KEY (land, no))";

    fn name(text: &str) -> Name {
        Name::new(text).unwrap()
    }

    /// `catalog` once every reference is served by an index that is ready.
    fn served(mut catalog: Catalog) -> Catalog {
        for _ in 0..catalog.unserved().len() {
            let unserved = catalog.unserved();
            let Some((rows, reference)) = unserved.first() else {
                break;
            };
            let (serving, id) = catalog.serve(*rows, reference).unwrap();
            catalog = serving.advance(id, Phase::Ready).unwrap();
        }
        assert_eq!(catalog.unserved(), []);
        catalog
    }

    /// The indexes of `rows` that nobody asked for, by name, and those on their
    /// way out among them.
    fn referring(catalog: &Catalog, rows: Rows) -> [Vec<String>; 2] {
        let indexes = catalog.indexes().iter().map(|(_, index)| index);
        let indexes = indexes.filter(|index| {
            index.purpose() == Purpose::Referring && index.carriers() == rows.carriers()
        });
        let indexes: Vec<_> = indexes.collect();
        [Phase::Ready, Phase::Leaving].map(|phase| {
            let at = indexes.iter().filter(|index| index.phase() == phase);
            at.map(|index| index.name().to_string()).collect()
        })
    }

    /// The table of homes with a reference by the code of the town, and that
    /// table with `more` after it was served.
    fn homes(more: &str) -> (Catalog, Rows) {
        let (towns, _) = done(&Catalog::default(), TOWN);
        let home = "CREATE TABLE home (land INTEGER, no INTEGER, \
                    CONSTRAINT short FOREIGN KEY (land) REFERENCES town (code))";
        let (homes, rows) = done(&towns, home);
        let (homes, _) = done(&served(homes), more);
        (homes, rows)
    }

    const LONG: &str = "ALTER TABLE home ADD CONSTRAINT long FOREIGN KEY (land, no) \
                        REFERENCES town (land, no)";

    #[test]
    fn an_index_that_a_longer_one_does_for_goes() {
        let (homes, rows) = homes(LONG);
        assert_eq!(referring(&homes, rows), [vec!["short".to_owned()], vec![]]);
        let more = served(homes);
        // The shorter one is still there until something else changes.
        let (after, _) = done(&more, "ALTER TABLE home ADD COLUMN size INTEGER");
        let [long, short] = ["long", "short"].map(|name| vec![name.to_owned()]);
        assert_eq!(referring(&after, rows), [long, short]);
        assert_eq!(after.unserved(), []);
        let town = Rows::Nodes(after.node_label(&name("town")).unwrap());
        // Those are the ones to clear, and not what someone asked for.
        let asked = (Sharing::Many, Phase::Ready);
        let (sizes, id) = asked_for(&after, ("sizes", &["size"]), rows, asked);
        let all = sizes.advance(id, Phase::Leaving).unwrap();
        let spared = all.spared(rows.carriers());
        let called = spared
            .iter()
            .map(|one| all.indexes().get(*one).unwrap().name());
        assert!(called.eq([&name("short")]), "{spared:?}");
        assert_eq!(all.spared(town.carriers()), []);
    }

    #[test]
    fn an_index_that_someone_asked_for_does_for_a_wider_one() {
        let (short, rows) = homes(LONG);
        let short = short.unbind(rows, &name("short")).unwrap();
        // The index of the longer one does for the shorter one.
        let again = "ALTER TABLE home ADD CONSTRAINT short FOREIGN KEY (land) \
                     REFERENCES town (code)";
        let (both, _) = done(&served(short), again);
        assert_eq!(both.unserved(), []);
        let of = (rows.carriers(), both.property(&name("land")).unwrap());
        let (building, id) = both.index(&name("lands"), of, Sharing::Many).unwrap();
        let staying = |catalog: &Catalog| {
            let without = catalog.unbind(rows, &name("long")).unwrap();
            let [staying, _] = referring(&without, rows);
            staying
        };
        assert_eq!(staying(&building), ["long"], "the other is not ready");
        let ready = building.advance(id, Phase::Ready).unwrap();
        assert_eq!(staying(&ready), [""; 0]);
    }

    #[test]
    fn an_index_that_is_called_as_a_reference_stays_without_it() {
        let (homes, rows) = homes("ALTER TABLE home ADD COLUMN size INTEGER");
        let of = (rows.carriers(), homes.property(&name("size")).unwrap());
        let (building, id) = homes.index(&name("short"), of, Sharing::Many).unwrap();
        let ready = building.advance(id, Phase::Ready).unwrap();
        let without = ready.unbind(rows, &name("short")).unwrap();
        assert_eq!(without.indexes().get(id).unwrap().phase(), Phase::Ready);
        assert_eq!(
            referring(&without, rows),
            [vec![], vec!["short".to_owned()]]
        );
    }

    /// `catalog` with the index `called` of `columns` of `rows`, as `sharing`
    /// says and at `phase`.
    fn asked_for(
        catalog: &Catalog,
        (called, columns): (&str, &[&str]),
        rows: Rows,
        (sharing, phase): (Sharing, Phase),
    ) -> (Catalog, IndexId) {
        let columns = columns
            .iter()
            .map(|it| catalog.property(&name(it)).unwrap());
        let by: By = By::new(columns.map(Sorted::from)).unwrap();
        let of = (rows.carriers(), by);
        let (building, id) = catalog.index(&name(called), of, sharing).unwrap();
        let at = match phase {
            Phase::Ready => building.advance(id, phase).unwrap(),
            Phase::Building | Phase::Leaving | Phase::Gone => building,
        };
        (at, id)
    }

    #[test]
    fn an_index_that_is_let_go_stays_for_a_reference_alone() {
        let plain = (Sharing::Many, Phase::Ready);
        let (towns, town) = done(&Catalog::default(), TOWN);
        let (homes, home) = done(&towns, "CREATE TABLE home (land INTEGER, size INTEGER)");
        let referring = |catalog: &Catalog| {
            let short = "ALTER TABLE home ADD CONSTRAINT short FOREIGN KEY (land) \
                         REFERENCES town (code)";
            done(catalog, short).0
        };
        let after = |catalog: &Catalog, id| {
            let called = catalog.indexes().get(id).unwrap().name();
            let released = catalog.release(id, called).unwrap();
            let index = released.indexes().get(id).unwrap();
            (index.name().to_string(), index.phase())
        };
        let stays = ("short".to_owned(), Phase::Ready);
        let goes = |called: &str| (called.to_owned(), Phase::Leaving);

        let (lands, first) = asked_for(&homes, ("lands", &["land"]), home, plain);
        let alone = referring(&lands);
        assert_eq!(alone.unserved(), []);
        assert_eq!(after(&alone, first), stays);
        // Another one does for the reference as soon as it is ready.
        let more = |phase| {
            asked_for(
                &alone,
                ("more", &["land", "size"]),
                home,
                (Sharing::Many, phase),
            )
            .0
        };
        assert_eq!(after(&more(Phase::Building), first), stays);
        assert_eq!(after(&more(Phase::Ready), first), goes("lands"));
        // One of another column or of another table does for no reference.
        for (column, rows) in [("size", home), ("land", town)] {
            let (other, id) = asked_for(&alone, ("other", &[column]), rows, plain);
            assert_eq!(after(&other, id), goes("other"), "{column}");
        }
        // One that is not ready, or that keeps values apart, is not kept.
        for so in [
            (Sharing::Many, Phase::Building),
            (Sharing::One, Phase::Ready),
        ] {
            let (other, id) = asked_for(&homes, ("other", &["land"]), home, so);
            assert_eq!(after(&referring(&other), id), goes("other"), "{so:?}");
        }
    }

    #[test]
    fn what_becomes_of_rows_is_kept_with_a_reference() {
        let (towns, _) = done(&Catalog::default(), TOWN);
        let acts = [
            "NO ACTION",
            "RESTRICT",
            "CASCADE",
            "SET NULL",
            "SET DEFAULT",
        ];
        for (at, act) in acts.into_iter().enumerate() {
            let home = format!(
                "CREATE TABLE home (land INTEGER REFERENCES town (code) \
                 ON DELETE {act} ON UPDATE CASCADE)"
            );
            let (homes, rows) = done(&towns, &home);
            let bytes = homes.encode().unwrap();
            assert_eq!(Catalog::decode(&bytes).as_ref(), Ok(&homes), "{act}");
            let actions = homes.table(rows).unwrap().references()[0].actions();
            assert_eq!(usize::from(actions.on_delete.tag()), at);
        }
    }

    #[test]
    fn a_reference_is_begun_once_and_can_be_given_up() {
        let (sized, rows) = homes("ALTER TABLE home ADD COLUMN size INTEGER");
        let own = "ALTER TABLE home ADD CONSTRAINT own UNIQUE (size)";
        let size = (rows.carriers(), sized.property(&name("size")).unwrap());
        let (building, id) = sized.index(&name("own"), size, Sharing::One).unwrap();
        let (homes, _) = done(&building.advance(id, Phase::Ready).unwrap(), own);
        let town = homes.node_label(&name("town")).unwrap();
        let to = |catalog: &Catalog, label| {
            let naming = catalog.tables().referring_to(label);
            naming.map(|(of, reference)| (of, reference.name().clone()))
        };
        let Rows::Nodes(home) = rows else {
            panic!("they are vertices");
        };
        assert_eq!(to(&homes, town), Some((rows, name("short"))));
        assert_eq!(to(&homes, home), None);

        let begun_as = |called: &str| {
            let own_rows = "FOREIGN KEY (no) REFERENCES home (size)";
            let more = format!("ALTER TABLE home ADD CONSTRAINT {called} {own_rows}");
            let coming = begun(&homes, &more).0.unwrap();
            let reference = coming.table(rows).unwrap().references()[1].clone();
            (coming, reference)
        };
        let ((first, one), (_, other)) = (begun_as("first"), begun_as("second"));
        assert_eq!(to(&first, home), None, "its own rows alone name them");
        assert_eq!(first.refer(rows, &one).as_ref(), Ok(&first));
        let busy = Undeclared::Busy(name("home"));
        assert_eq!(first.refer(rows, &other), Err(busy.clone()));
        // Only the one that is coming can go meanwhile.
        assert_eq!(first.unbind(rows, &name("short")), Err(busy));
        let without = first.unbind(rows, &name("first")).unwrap();
        let [named, before] = [&without, &homes].map(|it| it.table(rows).unwrap().references());
        assert_eq!(named, before);

        let since = first.table(rows).unwrap().since();
        let settled = first.settle(rows, since).unwrap();
        let twice = settled.refer(rows, &one);
        assert_eq!(twice, Err(Undeclared::KeyExists(name("first"))));
    }
}
