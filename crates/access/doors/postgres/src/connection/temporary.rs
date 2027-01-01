//! The tables that are of one connection only.
//!
//! Nothing of them is on any shard. They are what a transaction made that is never over,
//! over shards that [hold nothing](nowhere). A statement is done on one of two sides: by
//! the space, or by that transaction. What it reads of the other side is asked there first
//! and given to it as parameters, which it reads as a view.

mod domain;
mod looked;
mod nowhere;
mod shown;

use std::collections::BTreeMap;
use std::iter;
use std::time::Duration;

use leaph_gql::ast::Enumeration;
use leaph_sql::OnCommit;
use oleaph_gql::{Answer, Explained, Lent, Parsed, Rows, Sequence, Shape};
use oleaph_query::{Catalog, Name, Queries, Room, Saved, TEMPORARY, Text, Transaction, Value};
use oleaph_shard::SpaceId;

pub(super) use self::domain::Domain;
pub(super) use self::looked::{Looked, Named, Side};
use self::nowhere::Nowhere;
pub(super) use self::shown::Shown;
use crate::refusal::{Refusal, State};

/// The shards of all of them.
static NOWHERE: Nowhere = Nowhere;

/// The tables of a connection, none before one is made.
#[derive(Debug, Default)]
pub(super) struct Temporary {
    held: Option<Box<Held>>,
    /// What they take their memory of.
    room: Room,
}

/// Tables, and where they can go back to.
#[derive(Debug)]
struct Held {
    tables: Transaction<'static, Nowhere>,
    ends: Ends,
    /// How they were at the beginning of the transaction that the connection is in, and
    /// at each of its savepoints: those that are not here saw no change since the last.
    levels: Vec<(Saved, Ends)>,
}

/// What becomes of each at the end of a transaction.
type Ends = BTreeMap<Rows, OnCommit>;

impl Held {
    /// None, which take their memory of what `room` does.
    async fn new(room: Room) -> Result<Self, Refusal> {
        let queries = Queries::new(&NOWHERE).in_room(room);
        let mut tables = queries.begin(SpaceId::DEFAULT);
        if let Ok(schema) = Name::new(TEMPORARY) {
            tables.house(&schema).await?;
        }
        Ok(Self {
            tables,
            ends: Ends::new(),
            levels: Vec::new(),
        })
    }

    /// Forgets how they were at `level` and all after it.
    fn forget(&mut self, level: usize) {
        let forgotten = self.levels.split_off(level.min(self.levels.len()));
        let kept = self.levels.last().map(|(saved, _)| *saved);
        let first = forgotten.first().map(|(saved, _)| *saved);
        if let Some(saved) = first.filter(|saved| kept != Some(*saved)) {
            self.tables.release(saved);
        }
    }

    /// Does what `words` say, which take nothing.
    async fn say(&mut self, words: String) -> Result<Answer, Refusal> {
        let text = Text::sql(words);
        Ok(self.tables.ask(text, &BTreeMap::new()).await?)
    }

    /// The names of those tables that end as `ends` says, as SQL writes them.
    fn ending(&self, ends: impl Fn(OnCommit) -> bool) -> Vec<String> {
        let Some(catalog) = self.tables.own() else {
            return Vec::new();
        };
        let there = catalog.standing().map(|(rows, _)| rows);
        let ending = there.filter(|rows| self.ends.get(rows).is_some_and(|how| ends(*how)));
        let ending = ending.map(|rows| Named::of(catalog.called(rows).as_str()).spelt());
        ending.collect()
    }

    /// Empties `tables` and drops them.
    async fn remove(&mut self, tables: &[String]) -> Result<(), Refusal> {
        if tables.is_empty() {
            return Ok(());
        }
        let tables = tables.join(", ");
        let _emptied = self.say(format!("TRUNCATE {tables} CASCADE")).await?;
        let _dropped = self.say(format!("DROP TABLE {tables} CASCADE")).await?;
        Ok(())
    }
}

impl Temporary {
    /// None, which are to take their memory of what `room` does.
    pub(super) const fn in_room(room: Room) -> Self {
        Self { held: None, room }
    }

    /// What there is, if anything was made.
    pub(super) fn catalog(&self) -> Option<&Catalog> {
        self.held.as_ref()?.tables.own()
    }

    /// What `text` has to do with them, if anything.
    ///
    /// # Errors
    ///
    /// When there is no room to read it.
    pub(super) fn look(&self, text: &Text) -> Result<Option<Looked>, Refusal> {
        Ok(Looked::of(text, self.catalog(), &self.room)?)
    }

    /// The memory for one thing more that the connection does.
    pub(super) fn room(&self) -> Room {
        self.room.another()
    }

    /// `text`, where names are looked for among them first.
    pub(super) fn before(text: Text) -> Text {
        match Name::new(TEMPORARY) {
            Ok(schema) => text.first_within(schema),
            Err(_) => text,
        }
    }

    /// They may change from here on, in a transaction that has `level` savepoints and began
    /// at `since`.
    pub(super) async fn begin(&mut self, level: usize, since: Duration) -> Result<(), Refusal> {
        let held = match self.held.take() {
            Some(held) => held,
            None => Box::new(Held::new(self.room.clone()).await?),
        };
        let held = self.held.insert(held);
        held.tables.stand_at(since);
        if held.levels.len() <= level {
            let now = (held.tables.save(), held.ends.clone());
            held.levels.resize(level.saturating_add(1), now);
        }
        Ok(())
    }

    /// Goes back to where they were at `level`, 0 of which is the beginning of the
    /// transaction.
    pub(super) fn back(&mut self, level: usize) {
        let Some(held) = &mut self.held else {
            return;
        };
        if let Some((saved, ends)) = held.levels.get(level).cloned() {
            held.tables.back(saved);
            held.ends = ends;
            held.forget(level);
        }
    }

    /// Never goes back to `level`, nor to any after it.
    pub(super) fn release(&mut self, level: usize) {
        if let Some(held) = &mut self.held {
            held.forget(level);
        }
    }

    /// The answer to `text` by them, whose names are looked for there.
    pub(super) async fn ask(
        &mut self,
        text: Text,
        parameters: &BTreeMap<String, Value>,
    ) -> Result<Answer, Refusal> {
        let held = self.held.as_mut().ok_or_else(absent)?;
        let answer = held.tables.ask(text, parameters).await?;
        // They are never held against anything else than each other.
        held.tables.claim().await?;
        Ok(answer)
    }

    /// The answer to the query `text` by them, which changes nothing.
    pub(super) async fn read(
        &mut self,
        text: Text,
        parameters: &BTreeMap<String, Value>,
    ) -> Result<Answer, Refusal> {
        let held = self.held.as_mut().ok_or_else(absent)?;
        // A query that fails takes what was done before it along.
        let was = held.tables.save();
        let answer = held.tables.ask(text, parameters).await;
        if answer.is_err() {
            held.tables.back(was);
        }
        held.tables.release(was);
        Ok(answer?)
    }

    /// The one called `name` ends as `ends` says, unless it is said already.
    pub(super) fn end_as(&mut self, name: &Name, ends: OnCommit) {
        let rows = self.catalog().and_then(|catalog| catalog.rows_called(name));
        if let Some((held, rows)) = self.held.as_mut().zip(rows) {
            let _new = held.ends.insert(rows, ends);
        }
    }

    /// What `parsed` takes and gives by them.
    pub(super) async fn shape(&self, parsed: &Parsed) -> Result<Shape, Refusal> {
        let held = self.held.as_ref().ok_or_else(absent)?;
        Ok(held.tables.shape(parsed).await?)
    }

    /// How `text` is answered by them.
    pub(super) async fn explain(
        &self,
        text: &Text,
        parameters: &BTreeMap<String, Value>,
    ) -> Result<Explained, Refusal> {
        let held = self.held.as_ref().ok_or_else(absent)?;
        Ok(held.tables.explain(text, parameters).await?)
    }

    /// The sequence of them that `names` name, if there is one.
    pub(super) fn sequence(&self, names: &[String]) -> Option<Sequence> {
        let (first, rest) = names.split_first()?;
        let within = format!("{TEMPORARY}.{first}");
        let within = iter::once(&within).chain(rest).collect::<Vec<_>>();
        let whole = names.iter().collect::<Vec<_>>();
        let mut found = [within, whole].into_iter();
        found.find_map(|parts| self.catalog()?.sequence_by(&parts).ok().flatten())
    }

    /// Has the functions and the types be known that are `lent`, as far as they are not.
    pub(super) async fn borrow(&mut self, lent: &Lent) -> Result<(), Refusal> {
        if let Some(held) = self.held.as_mut().filter(|_| !lent.is_empty()) {
            held.tables.borrow(lent).await?;
        }
        Ok(())
    }

    /// Has the values of `of` be known, as far as they are not.
    pub(super) async fn learn(&mut self, of: &Enumeration) -> Result<(), Refusal> {
        let Some(held) = &mut self.held else {
            return Ok(());
        };
        let known = Name::new(of.name()).ok();
        let known = known.and_then(|name| Some(held.tables.own()?.enumerated(&name)?.1));
        let known = known.map(|known| known.says().labels().to_vec());
        if known.as_deref() == Some(of.labels()) {
            return Ok(());
        }
        let named = Named::of(of.name());
        if let Some(schema) = named.schema() {
            let _there = held
                .say(format!("CREATE SCHEMA IF NOT EXISTS {schema}"))
                .await?;
        }
        let labels = of.labels().iter();
        let labels: Vec<_> = labels.map(|label| label.replace('\'', "''")).collect();
        let name = named.spelt();
        if known.is_none() {
            let made = format!("CREATE TYPE {name} AS ENUM ('{}')", labels.join("', '"));
            let _made = held.say(made).await?;
            return Ok(());
        }
        let befores = labels.iter().zip(labels.iter().skip(1));
        for (before, label) in befores {
            let added = format!("ADD VALUE IF NOT EXISTS '{label}' AFTER '{before}'");
            let _added = held.say(format!("ALTER TYPE {name} {added}")).await?;
        }
        Ok(())
    }

    /// Has the domains be there that `told` tells of, as [`Domain::told`] has them where it
    /// is asked with the parameters `plain`.
    pub(super) async fn confine(
        &mut self,
        told: &Answer,
        plain: &BTreeMap<String, Value>,
    ) -> Result<(), Refusal> {
        let Some(held) = &mut self.held else {
            return Ok(());
        };
        let domains = told.rows().iter().filter_map(|row| match row.last() {
            Some(Value::Text(says)) => Some((Domain::of(row)?, says)),
            _ => None,
        });
        let domains: Vec<_> = domains.collect();
        let mut gone = Vec::new();
        let mut new = Vec::new();
        for (domain, says) in domains {
            let there = held.tables.ask(domain.told(), plain).await?;
            let own = there.rows().last();
            let is_same = own.is_some_and(|own| own.last() == Some(&Value::Text(says.clone())));
            // One of another that is made anew is as well.
            if is_same && gone.is_empty() {
                continue;
            }
            gone.extend(own.map(|_| domain.dropped()));
            new.extend([domain.housed(), domain.made(says)]);
        }
        // What is one of another comes after it, and goes before.
        for words in gone.into_iter().rev().chain(new) {
            let _done = held.say(words).await?;
        }
        Ok(())
    }

    /// Takes all rows out of those of `named` that are there and that no others name.
    pub(super) async fn empty(&mut self, named: &[Named]) -> Result<(), Refusal> {
        let Some(held) = &mut self.held else {
            return Ok(());
        };
        let there = |table: &&Named| {
            let rows = |name| held.tables.own()?.rows_called(&name);
            table.whole().and_then(rows).is_some()
        };
        let there: Vec<_> = named.iter().filter(there).map(Named::spelt).collect();
        if there.is_empty() {
            return Ok(());
        }
        let was = held.tables.save();
        // Where others name what they hold, who drops them hears of that.
        if held
            .say(format!("TRUNCATE {}", there.join(", ")))
            .await
            .is_err()
        {
            held.tables.back(was);
        }
        held.tables.release(was);
        Ok(())
    }

    /// The transaction is over that changed them, if one did: some of them are as well.
    pub(super) async fn finish(&mut self) -> Result<(), Refusal> {
        let Some(held) = self.held.as_mut().filter(|held| !held.levels.is_empty()) else {
            return Ok(());
        };
        let dropped = held.ending(|ends| ends == OnCommit::Drop);
        held.remove(&dropped).await?;
        let emptied = held.ending(|ends| ends == OnCommit::Delete);
        if !emptied.is_empty() {
            let _emptied = held.say(format!("TRUNCATE {}", emptied.join(", "))).await?;
        }
        Ok(())
    }

    /// Drops all of them.
    pub(super) async fn clear(&mut self) -> Result<(), Refusal> {
        let Some(held) = &mut self.held else {
            return Ok(());
        };
        let all = held.tables.own().map(|catalog| {
            let all = catalog.standing();
            let all = all.map(|(rows, _)| Named::of(catalog.called(rows).as_str()).spelt());
            all.collect::<Vec<_>>()
        });
        held.remove(&all.unwrap_or_default()).await
    }
}

/// That there are none of them.
fn absent() -> Refusal {
    let said = "the connection has no temporary table of that name";
    Refusal::new(State::UndefinedTable, said)
}
