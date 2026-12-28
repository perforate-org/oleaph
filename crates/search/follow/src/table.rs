//! What a database says of a table, and the statements that read it.

use postgres_protocol::escape::{escape_identifier, escape_literal};

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::rows::Row;
use crate::rows::key::Key;
use crate::rows::value::Kind;
use crate::trouble::Trouble;
use crate::wire::change::{Cell, Layout, TableId, TypeId};
use crate::wire::{Connection, Rows};

/// What of a table is shown to those who search.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct View {
    /// The columns that documents have besides those of the key; all where
    /// it is left out.
    pub columns: Option<Vec<String>>,
    /// The rows that are documents, as SQL; all where it is left out.
    pub condition: Option<String>,
}

/// What documents are made of. Rows are copied again once it differs.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub(crate) struct Making {
    /// The columns that are read, each with its type.
    columns: Vec<(String, TypeId)>,
    conditions: Vec<String>,
}

/// A table that is followed, as its publication shows it.
#[derive(Debug, Clone)]
pub(crate) struct Table {
    id: TableId,
    /// Its name with its schema, quoted.
    name: String,
    /// The columns that the log tells of, each with its type.
    told: Vec<(String, TypeId)>,
    /// Those of them that are read.
    columns: Vec<Column>,
    /// The columns of its primary key, each with its type as SQL has it.
    key: Vec<(String, String)>,
    /// Which rows are read, as SQL: those for which all of it holds.
    conditions: Vec<String>,
    /// Whether the log tells which rows are documents.
    telling: Telling,
}

/// What the log of a table is good for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Telling {
    /// It tells the rows as they are to be.
    Rows,
    /// It tells which rows changed: whether one is a document, only the
    /// database says.
    Keys,
    /// So too, as it tells of the table as it was not when it was looked at.
    Strange,
}

#[derive(Debug, Clone)]
struct Column {
    name: String,
    type_id: TypeId,
    kind: Kind,
}

/// A table before it is known what is shown of it.
#[derive(Debug, Clone)]
pub(crate) struct Found {
    id: TableId,
    name: String,
}

/// The oldest version of `PostgreSQL` that is followed, as it numbers itself.
const OLDEST: u32 = 140_000;

/// The first version whose publications may leave out columns.
const COLUMNS: u32 = 150_000;

/// The one row of `rows`.
fn only(rows: Rows) -> Option<Vec<Option<String>>> {
    rows.into_iter().next()
}

/// The version of the database of `connection`.
async fn version(connection: &mut Connection) -> Result<u32, Trouble> {
    let rows = connection.rows("SHOW server_version_num").await?;
    let version = only(rows).and_then(|row| row.into_iter().next()??.parse().ok());
    recent(version.ok_or(Trouble::Unexpected("no version"))?)
}

/// `version`, unless what is needed was not there in it.
fn recent(version: u32) -> Result<u32, Trouble> {
    if version < OLDEST {
        return Err(Trouble::Unfit(
            "the database is older than PostgreSQL 14".to_owned(),
        ));
    }
    Ok(version)
}

/// Which columns `a` a publication `p` shows in `version`, and which rows.
/// Before version 15, it is every one.
const fn shown_of(version: u32) -> (&'static str, &'static str) {
    if version < COLUMNS {
        ("a.attgenerated = ''", "NULL")
    } else {
        ("a.attname = ANY (p.attnames)", "p.rowfilter")
    }
}

impl Found {
    /// The table called `name`, which is in the schema `public` unless
    /// it says another.
    pub(crate) async fn find(connection: &mut Connection, name: &str) -> Result<Self, Trouble> {
        let _version = version(connection).await?;
        let public = format!("public.{name}");
        let full = if name.contains('.') { name } else { &public };
        let rows = connection
            .rows(&format!(
                "SELECT c.oid, format('%I.%I', n.nspname, c.relname), c.relkind, \
                 EXISTS (SELECT FROM pg_catalog.pg_index i WHERE i.indrelid = c.oid AND i.indisprimary), \
                 (SELECT bool_and(r.relreplident IN ('d', 'f')) FROM pg_catalog.pg_class r \
                  WHERE r.oid = c.oid OR r.oid IN (SELECT relid FROM pg_catalog.pg_partition_tree(c.oid))) \
                 FROM pg_catalog.pg_class c JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
                 WHERE c.oid = pg_catalog.to_regclass({})",
                escape_literal(full).trim_start()
            ))
            .await?;
        let unfit = |why: &str| Trouble::Unfit(format!("{name} {why}"));
        let row = only(rows).ok_or_else(|| unfit("is no table there"))?;
        let [
            Some(id),
            Some(quoted),
            Some(form),
            Some(keyed),
            Some(telling),
        ] = row.as_slice()
        else {
            return Err(Trouble::Unexpected("no table"));
        };
        // Once a table is published that does not tell its rows apart, the
        // database refuses to change it: nothing is made before this.
        if !matches!(form.as_str(), "r" | "p") {
            return Err(unfit("is no table"));
        }
        if keyed != "t" {
            return Err(unfit("has no primary key, by which documents are named"));
        }
        if telling != "t" {
            return Err(unfit(
                "tells of changes by another key than its primary one (REPLICA IDENTITY)",
            ));
        }
        Ok(Self {
            id: id.parse().map_err(|_| Trouble::Unexpected("no table"))?,
            name: quoted.clone(),
        })
    }

    /// The columns of its primary key, each with its type.
    pub(crate) async fn key(
        &self,
        connection: &mut Connection,
    ) -> Result<Vec<(String, String)>, Trouble> {
        let rows = connection
            .rows(&format!(
                "SELECT a.attname, pg_catalog.format_type(a.atttypid, a.atttypmod) \
                 FROM pg_catalog.pg_index i \
                 CROSS JOIN LATERAL unnest(i.indkey::int2[]) WITH ORDINALITY k(num, at) \
                 JOIN pg_catalog.pg_attribute a ON a.attrelid = i.indrelid AND a.attnum = k.num \
                 WHERE i.indrelid = {} AND i.indisprimary AND k.at <= i.indnkeyatts ORDER BY k.at",
                self.id
            ))
            .await?;
        let columns = rows.into_iter().map(|row| {
            let [name, kind] = <[_; 2]>::try_from(row).ok()?;
            Some((name?, kind?))
        });
        let columns = columns.collect::<Option<Vec<_>>>();
        columns
            .filter(|columns| !columns.is_empty())
            .ok_or(Trouble::Unexpected("no key"))
    }

    pub(crate) const fn id(&self) -> TableId {
        self.id
    }

    /// Makes `publication`, of the table.
    ///
    /// It is of every column and row. If it were of some, the database would
    /// refuse changes of rows whose condition is not of the key alone, and
    /// refuse to drop the columns.
    pub(crate) async fn publish(
        &self,
        connection: &mut Connection,
        publication: &str,
    ) -> Result<(), Trouble> {
        let _made = connection
            .ask(&format!(
                "CREATE PUBLICATION {} FOR TABLE {} WITH (publish_via_partition_root = true)",
                escape_identifier(publication),
                self.name
            ))
            .await?;
        Ok(())
    }

    /// The table as `publication` tells of it, and `view` shows it.
    pub(crate) async fn shown_by(
        self,
        connection: &mut Connection,
        publication: &str,
        view: &View,
    ) -> Result<Table, Trouble> {
        let key = self.key(connection).await?;
        let (shown, condition) = shown_of(version(connection).await?);
        let rows = connection
            .rows(&format!(
                "WITH RECURSIVE based(id, base) AS ( \
                   SELECT a.atttypid, a.atttypid FROM pg_catalog.pg_attribute a \
                   WHERE a.attrelid = {id} AND a.attnum > 0 AND NOT a.attisdropped \
                   UNION SELECT b.id, t.typbasetype FROM based b \
                   JOIN pg_catalog.pg_type t ON t.oid = b.base WHERE t.typbasetype <> 0) \
                 SELECT a.attname, a.atttypid, t.typname, e.typname, e.typdelim, {condition} \
                 FROM pg_catalog.pg_attribute a \
                 JOIN pg_catalog.pg_class c ON c.oid = a.attrelid \
                 JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
                 JOIN pg_catalog.pg_publication_tables p \
                   ON p.schemaname = n.nspname AND p.tablename = c.relname \
                 JOIN based b ON b.id = a.atttypid \
                 JOIN pg_catalog.pg_type t ON t.oid = b.base AND t.typbasetype = 0 \
                 LEFT JOIN pg_catalog.pg_type e ON e.oid = t.typelem AND t.typcategory = 'A' \
                 WHERE a.attrelid = {id} AND a.attnum > 0 AND NOT a.attisdropped \
                 AND p.pubname = {publication} AND {shown} ORDER BY a.attnum",
                id = self.id,
                publication = escape_literal(publication).trim_start(),
            ))
            .await?;
        let mut among = None;
        let columns = rows.into_iter().map(|row| {
            let [name, type_id, base, element, delimiter, filter] = <[_; 6]>::try_from(row).ok()?;
            among = filter;
            let kind = match element {
                Some(element) => Kind::of(&element).listed(delimiter?.chars().next()?),
                None => Kind::of(&base?),
            };
            Some(Column {
                name: name?,
                type_id: type_id?.parse().ok()?,
                kind,
            })
        });
        let columns = columns.collect::<Option<Vec<_>>>();
        let columns = columns.ok_or(Trouble::Unexpected("no columns"))?;
        let has = |name: &str| columns.iter().any(|column| column.name == name);
        if !key.iter().all(|(name, _)| has(name)) {
            return Err(Trouble::Unfit(format!(
                "the publication {publication} does not tell of the primary key of {}",
                self.name
            )));
        }
        let wanted = view.columns.as_deref();
        if let Some(missing) = wanted.and_then(|names| names.iter().find(|name| !has(name))) {
            return Err(Trouble::Unfit(format!(
                "{} has no column {missing}, or the publication does not tell of it",
                self.name
            )));
        }
        let is_read = |column: &Column| {
            let named = |name: &String| *name == column.name;
            wanted.is_none_or(|names| names.iter().any(named))
                || key.iter().any(|(name, _)| named(name))
        };
        Ok(Table {
            id: self.id,
            name: self.name,
            told: columns
                .iter()
                .map(|column| (column.name.clone(), column.type_id))
                .collect(),
            columns: columns
                .iter()
                .filter(|column| is_read(column))
                .cloned()
                .collect(),
            key,
            conditions: among.into_iter().chain(view.condition.clone()).collect(),
            telling: match view.condition {
                Some(_) => Telling::Keys,
                None => Telling::Rows,
            },
        })
    }
}

impl Table {
    pub(crate) const fn id(&self) -> TableId {
        self.id
    }

    pub(crate) fn key(&self) -> &[(String, String)] {
        &self.key
    }

    /// What its documents are made of.
    pub(crate) fn making(&self) -> Making {
        let columns = self.columns.iter();
        Making {
            columns: columns
                .map(|column| (column.name.clone(), column.type_id))
                .collect(),
            conditions: self.conditions.clone(),
        }
    }

    /// The columns that are read, each with its kind.
    fn kinds(&self) -> Vec<(String, Kind)> {
        let columns = self.columns.iter();
        columns
            .map(|column| (column.name.clone(), column.kind.clone()))
            .collect()
    }

    /// The documents of `rows`, which were read as they are asked for here,
    /// by their ids, and the key of the last.
    pub(crate) fn documents(
        &self,
        rows: Rows,
    ) -> Result<(BTreeMap<String, String>, Option<Key>), Trouble> {
        let columns = self.kinds();
        let (mut documents, mut last) = (BTreeMap::new(), None);
        for row in rows {
            let cells = row.into_iter();
            let cells: Vec<Cell> = cells
                .map(|cell| cell.map_or(Cell::Null, Cell::Text))
                .collect();
            let key = self.key_of(&columns, &cells)?;
            let id = key.id();
            let json = Row::new(&columns, &cells).document(&id)?;
            let _other = documents.insert(id, json);
            last = Some(key);
        }
        Ok((documents, last))
    }

    /// The key in a row of `cells`, laid out as `columns`.
    pub(crate) fn key_of(
        &self,
        columns: &[(String, Kind)],
        cells: &[Cell],
    ) -> Result<Key, Trouble> {
        let told = |name: &str| {
            let at = columns.iter().position(|(column, _)| column == name)?;
            match cells.get(at)? {
                Cell::Text(text) => Some(text.clone()),
                Cell::Null | Cell::Unchanged => None,
            }
        };
        let values = self.key.iter().map(|(name, _)| told(name));
        let values = values.collect::<Option<_>>().map(Key::new);
        values.ok_or(Trouble::Unexpected("a row without its key"))
    }

    /// The columns of `layout`, each with its kind, and what rows laid out
    /// so are good for: those of another time have other columns.
    pub(crate) fn laid_out(&self, layout: &Layout) -> (Vec<(String, Kind)>, Telling) {
        let columns = layout.columns.iter().map(|(name, _)| {
            let same = self.columns.iter().find(|column| column.name == *name);
            let kind = same.map_or(Kind::Hidden, |column| column.kind.clone());
            (name.clone(), kind)
        });
        let telling = if layout.columns == self.told {
            self.telling
        } else {
            Telling::Strange
        };
        (columns.collect(), telling)
    }

    /// The statement that reads the first `most` rows after the one of
    /// `after`, in the order of the key.
    pub(crate) fn rows_after(&self, after: Option<&Key>, most: u32) -> String {
        let key = self.key_columns();
        let after = after.map(|after| format!("({key}) > {}", self.tuple(after)));
        let order = self.key.iter().map(|(name, _)| escape_identifier(name));
        let order: Vec<_> = order.collect();
        format!(
            "{} ORDER BY {} LIMIT {most}",
            self.select(after),
            order.join(", ")
        )
    }

    /// The statement that reads those rows whose keys are `keys`.
    pub(crate) fn rows_of(&self, keys: &[Key]) -> String {
        let keys: Vec<_> = keys.iter().map(|key| self.tuple(key)).collect();
        // `IN` nothing is no SQL.
        let among = if keys.is_empty() {
            "false".to_owned()
        } else {
            format!("({}) IN ({})", self.key_columns(), keys.join(", "))
        };
        self.select(Some(among))
    }

    /// The statement that reads the keys of the rows whose documents are
    /// called as some of `ids`.
    pub(crate) fn keys_among(&self, ids: &[String]) -> String {
        let keys = ids.iter().filter_map(|id| Key::named(id, self.key.len()));
        let rows = self.rows_of(&keys.collect::<Vec<_>>());
        format!("SELECT {} FROM ({rows}) k", self.key_columns())
    }

    /// The ids of the documents of `rows`, of which only the keys were read.
    pub(crate) fn ids(rows: Rows) -> BTreeSet<String> {
        let keys = rows
            .into_iter()
            .filter_map(|row| row.into_iter().collect::<Option<_>>());
        keys.map(|values| Key::new(values).id()).collect()
    }

    fn select(&self, condition: Option<String>) -> String {
        let columns = self.columns.iter();
        let columns: Vec<_> = columns
            .map(|column| escape_identifier(&column.name))
            .collect();
        let conditions = self.conditions.iter().map(|held| format!("({held})"));
        let conditions: Vec<_> = conditions.chain(condition).collect();
        let mut select = format!("SELECT {} FROM {}", columns.join(", "), self.name);
        if !conditions.is_empty() {
            select.push_str(" WHERE ");
            select.push_str(&conditions.join(" AND "));
        }
        select
    }

    fn key_columns(&self) -> String {
        let columns = self.key.iter().map(|(name, _)| escape_identifier(name));
        columns.collect::<Vec<_>>().join(", ")
    }

    /// `key` as SQL has it.
    fn tuple(&self, key: &Key) -> String {
        let values = key.values().iter().zip(&self.key);
        let values = values.map(|(value, (_, kind))| {
            // A space keeps `E'…'` from joining what is before it.
            format!("{}::{kind}", escape_literal(value).trim_start())
        });
        format!("({})", values.collect::<Vec<_>>().join(", "))
    }
}

#[cfg(test)]
mod tests {
    use super::{Cell, Column, Key, Kind, Layout, Table, Telling, recent, shown_of};

    fn table(key: &[(&str, &str)], conditions: &[&str]) -> Table {
        let column = |name: &str, type_id, kind| Column {
            name: name.to_owned(),
            type_id,
            kind,
        };
        let owned = |&(name, kind): &(&str, &str)| (name.to_owned(), kind.to_owned());
        Table {
            id: 7,
            name: "public.goods".to_owned(),
            columns: vec![
                column("shop", 25, Kind::Text),
                column("no", 23, Kind::Number),
            ],
            key: key.iter().map(owned).collect(),
            told: vec![
                ("raw".to_owned(), 17),
                ("shop".to_owned(), 25),
                ("no".to_owned(), 23),
            ],
            conditions: conditions.iter().map(|&text| text.to_owned()).collect(),
            telling: Telling::Rows,
        }
    }

    fn key(values: &[&str]) -> Key {
        Key::new(values.iter().map(|&value| value.to_owned()).collect())
    }

    #[test]
    fn versions_from_14_are_followed_and_from_15_leave_out() {
        assert!(recent(130_022).is_err());
        assert_eq!(recent(140_000).ok(), Some(140_000));
        assert_eq!(shown_of(140_019).1, "NULL");
        assert_eq!(shown_of(150_000).1, "p.rowfilter");
    }

    #[test]
    fn a_table_is_read_a_part_at_a_time() {
        let one = table(&[("no", "integer")], &[]);
        assert_eq!(
            one.rows_after(None, 5),
            r#"SELECT "shop", "no" FROM public.goods ORDER BY "no" LIMIT 5"#
        );
        let two = table(
            &[("shop", "text"), ("no", "integer")],
            &["no > 1", "a OR b"],
        );
        assert_eq!(
            two.rows_after(Some(&key(&["o'b\\", "3"])), 5),
            r#"SELECT "shop", "no" FROM public.goods WHERE (no > 1) AND (a OR b) AND ("shop", "no") > (E'o''b\\'::text, '3'::integer) ORDER BY "shop", "no" LIMIT 5"#
        );
        let keys = [key(&["a", "1"]), key(&["b", "2"])];
        assert_eq!(
            two.rows_of(&keys),
            r#"SELECT "shop", "no" FROM public.goods WHERE (no > 1) AND (a OR b) AND ("shop", "no") IN (('a'::text, '1'::integer), ('b'::text, '2'::integer))"#
        );
        assert_eq!(
            one.keys_among(&["1".to_owned()]),
            r#"SELECT "no" FROM (SELECT "shop", "no" FROM public.goods WHERE ("no") IN (('1'::integer))) k"#
        );
        assert_eq!(
            one.rows_of(&[]),
            r#"SELECT "shop", "no" FROM public.goods WHERE false"#
        );
    }

    #[test]
    fn rows_of_another_layout_only_say_that_they_changed() {
        let table = table(&[("no", "integer")], &[]);
        let layout = |columns: &[(&str, u32)]| Layout {
            table: table.id(),
            columns: columns
                .iter()
                .map(|&(name, type_id)| (name.to_owned(), type_id))
                .collect(),
        };
        let (columns, telling) = table.laid_out(&layout(&[("raw", 17), ("shop", 25), ("no", 23)]));
        assert_eq!(telling, Telling::Rows);
        let kinds: Vec<_> = columns.into_iter().map(|(_, kind)| kind).collect();
        assert_eq!(kinds, [Kind::Hidden, Kind::Text, Kind::Number]);
        for other in [
            &[("shop", 25), ("no", 23)][..],
            &[("raw", 17), ("shop", 25), ("no", 20)],
        ] {
            assert_eq!(table.laid_out(&layout(other)).1, Telling::Strange);
        }
        let key = |cell| table.key_of(&table.kinds(), &[Cell::Null, cell]);
        assert_eq!(
            key(Cell::Text("3".to_owned())).unwrap(),
            Key::new(vec!["3".to_owned()])
        );
        assert!(key(Cell::Null).is_err());
    }

    #[test]
    fn rows_that_were_read_are_documents() {
        let table = table(&[("no", "integer")], &[]);
        let row = |shop: Option<&str>, no: &str| vec![shop.map(str::to_owned), Some(no.to_owned())];
        let (documents, last) = table
            .documents(vec![row(Some("a"), "1"), row(None, "2")])
            .unwrap();
        let documents: Vec<_> = documents.into_iter().collect();
        assert_eq!(
            documents,
            [
                ("1".to_owned(), r#"{"id":"1","shop":"a","no":1}"#.to_owned()),
                (
                    "2".to_owned(),
                    r#"{"id":"2","shop":null,"no":2}"#.to_owned()
                )
            ]
        );
        assert_eq!(last, Some(key(&["2"])));
        assert_eq!(table.documents(Vec::new()).unwrap().1, None);
    }

    #[test]
    fn keys_that_were_read_are_ids() {
        let row = |values: &[&str]| values.iter().map(|&text| Some(text.to_owned())).collect();
        let ids = Table::ids(vec![row(&["a", "1"]), row(&["b", "2"])]);
        let ids: Vec<_> = ids.into_iter().collect();
        assert_eq!(ids, [r#"["a","1"]"#, r#"["b","2"]"#]);
    }
}
