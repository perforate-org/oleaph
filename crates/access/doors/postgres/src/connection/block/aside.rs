//! Statements that have to do with the temporary tables of a connection.

use std::borrow::Cow;
use std::collections::BTreeMap;

use leaph_sql::{Access, Column, Fed, OnCommit, Verb};
use oleaph_client::Shards;
use oleaph_gql::{
    Answer, Asks, Defining, Derived, Explained, Likened, Parsed, Unfit, Whose, apart,
};
use oleaph_query::{Text, Value};
use oleaph_storage::Deadline;

use super::{Begun, Block, Company, Open};
use crate::cancel::Entry;
use crate::connection::settings::Settings;
use crate::connection::temporary::{Domain, Looked, Named, Shown, Side, Temporary};
use crate::refusal::{Refusal, State};

/// The values of parameters, by their names.
type Parameters = BTreeMap<String, Value>;

/// One statement of a connection that has to do with its temporary tables.
#[derive(Debug)]
pub(super) struct Aside<'b, 'a, S> {
    block: &'b mut Block<'a, S>,
    company: Company,
    entry: &'b Entry,
    settings: &'b Settings,
    /// When it is that it reads tables of the space which it does not change.
    moment: Deadline,
}

impl<'b, 'a, S: Shards> Aside<'b, 'a, S> {
    /// One that came in `company` over the connection of `block`, which has these
    /// `settings`.
    pub(super) fn new(
        block: &'b mut Block<'a, S>,
        (company, entry): (Company, &'b Entry),
        settings: &'b Settings,
    ) -> Self {
        let moment = block.shards.now();
        Self {
            block,
            company,
            entry,
            settings,
            moment,
        }
    }

    /// The answer to `text`, of which this was `looked` up.
    pub(super) async fn ask(
        &mut self,
        (verb, text, asks): (Verb, &Text, Asks),
        looked: &Looked,
        parameters: &Parameters,
    ) -> Result<Answer, Refusal> {
        looked.is_of_one_side()?;
        match looked.side() {
            Side::Shared | Side::Both => {
                let (text, given) = self.showing(text, looked, parameters).await?;
                self.shared((verb, &text, asks), &given).await
            }
            Side::Own => {
                self.block.may_aside(verb)?;
                self.change(text, looked, parameters).await
            }
        }
    }

    /// How `text`, of which this was `looked` up, is answered.
    pub(super) async fn explain(
        &self,
        (text, asks): (&Text, Asks),
        looked: &Looked,
        parameters: &Parameters,
    ) -> Result<Explained, Refusal> {
        looked.is_of_one_side()?;
        let path = self.settings.path();
        let (text, all) = self.block.tables(path).shown(text, looked).await?;
        // What rows it is shown says nothing of how it goes about them.
        let none = Answer::default();
        let mut given = parameters.clone();
        given.extend(all.iter().flat_map(|(_, shown)| shown.given(&none)));
        match looked.side() {
            Side::Shared | Side::Both => {
                let statement = (&text, asks);
                self.block.explained(statement, &given, self.settings).await
            }
            Side::Own => {
                let told = self.told(&text, &given);
                self.block.temporary.explain(&text, &told).await
            }
        }
    }

    /// The answer of the space.
    async fn shared(
        &mut self,
        statement: (Verb, &Text, Asks),
        parameters: &Parameters,
    ) -> Result<Answer, Refusal> {
        let with = (self.company, self.entry);
        apart(|| self.block.asked(statement, parameters, with, self.settings)).await
    }

    /// The answer of the space to the query `text`, wherever it reads.
    async fn queried(&mut self, text: &Text, parameters: &Parameters) -> Result<Answer, Refusal> {
        let (text, given) = match self.block.temporary.look(text)? {
            Some(looked) => self.showing(text, &looked, parameters).await?,
            None => (text.clone(), Cow::Borrowed(parameters)),
        };
        self.shared((Verb::Select, &text, Asks::Session), &given)
            .await
    }

    /// `parameters`, and what there is to know of the connection, for `text`.
    fn told<'p>(&self, text: &Text, parameters: &'p Parameters) -> Cow<'p, Parameters> {
        // What time it is, only the connection knows.
        let told = self
            .block
            .told((text, Asks::Session), parameters, self.settings);
        self.settings.placed(told)
    }

    /// The answer of the temporary tables to `text`.
    async fn own(&mut self, text: Text, parameters: &Parameters) -> Result<Answer, Refusal> {
        let told = self.told(&text, parameters).into_owned();
        let answer = self.block.temporary.ask(text, &told).await?;
        self.block.memory.keep(answer.recalled(), Whose::Own);
        Ok(answer)
    }

    /// What the temporary tables answer to the query `text`.
    async fn found(&mut self, text: Text, parameters: &Parameters) -> Result<Answer, Refusal> {
        let told = self.told(&text, parameters).into_owned();
        self.block.temporary.read(text, &told).await
    }

    /// `text`, of which this was `looked` up, as it is asked where it is done, and its
    /// `parameters` with the rows of the tables that are not there.
    async fn showing<'p>(
        &mut self,
        text: &Text,
        looked: &Looked,
        parameters: &'p Parameters,
    ) -> Result<(Text, Cow<'p, Parameters>), Refusal> {
        let path = self.settings.path();
        let (text, all) = self.block.tables(path).shown(text, looked).await?;
        let given = self.given(looked.side(), all).await?;
        Ok((text, Cow::Owned(joined(parameters, given))))
    }

    /// The parameters that have the rows of the tables `all`, which are not of `side`.
    async fn given(&mut self, side: Side, all: Vec<(Named, Shown)>) -> Result<Parameters, Refusal> {
        let mut given = Parameters::new();
        for (named, shown) in all {
            let reading = shown.reading(&format!("TABLE {}", named.spelt()));
            given.extend(shown.given(&apart(|| self.read(side, reading)).await?));
        }
        Ok(given)
    }

    /// The rows of the query `words`, of tables that are not of `side`.
    async fn read(&mut self, side: Side, words: String) -> Result<Answer, Refusal> {
        let text = Text::sql(words).within(self.settings.path());
        let none = Parameters::new();
        if side == Side::Shared {
            return self.found(Temporary::before(text), &none).await;
        }
        if self.block.open.is_none() {
            // It comes alone, and reads all of them as of one moment.
            let at = (self.block.space, self.moment);
            let asked = self.block.queries.read_at(at, text, &none);
            return self.entry.unless_stopped(asked).await;
        }
        self.shared((Verb::Select, &text, Asks::Nothing), &none)
            .await
    }

    /// Changes temporary tables as `text` says, or nothing.
    async fn change(
        &mut self,
        text: &Text,
        looked: &Looked,
        parameters: &Parameters,
    ) -> Result<Answer, Refusal> {
        self.begin().await?;
        let done = apart(|| self.changed(text, looked, parameters)).await;
        self.end(done).await
    }

    /// Drops all temporary tables.
    pub(super) async fn clear(&mut self) -> Result<(), Refusal> {
        self.begin().await?;
        let done = self.block.temporary.clear().await;
        self.end(done).await
    }

    /// Something is to change of them, in the transaction that is open or in one of its
    /// own.
    async fn begin(&mut self) -> Result<(), Refusal> {
        let now = self.block.now();
        if self.company == Company::Others {
            let new = || Open::new((Begun::Unsaid, now), Access::Unsaid);
            let _open = self.block.open.get_or_insert_with(new);
        }
        let level = self.block.saves();
        let since = self.block.open.as_ref().map_or(now, |open| open.since);
        self.block.temporary.begin(level, since).await
    }

    /// What came of it is `done`, which holds if nothing else is to come.
    async fn end<T>(&mut self, done: Result<T, Refusal>) -> Result<T, Refusal> {
        if self.block.open.is_some() {
            return done;
        }
        let temporary = &mut self.block.temporary;
        let finished = match done {
            Ok(done) => temporary.finish().await.map(|()| done),
            Err(refusal) => Err(refusal),
        };
        if finished.is_err() {
            temporary.back(0);
        }
        temporary.release(0);
        finished
    }

    async fn changed(
        &mut self,
        text: &Text,
        looked: &Looked,
        parameters: &Parameters,
    ) -> Result<Answer, Refusal> {
        let catalog = self.block.temporary.catalog();
        let made = looked.own().iter().filter_map(Named::whole);
        let made = made.filter(|name| catalog.is_none_or(|held| held.rows_called(name).is_none()));
        let made: Vec<_> = made.collect();
        let answer = match Parsed::in_room(text, &self.block.temporary.room()) {
            Err(Unfit::Defining(defining)) => {
                self.define((text, &defining), looked, parameters).await?
            }
            _ => self.edit(text, looked, parameters).await?,
        };
        for name in made {
            let ends = looked.ends().unwrap_or(OnCommit::Preserve);
            self.block.temporary.end_as(&name, ends);
        }
        Ok(answer)
    }

    /// Changes rows as `text` says.
    async fn edit(
        &mut self,
        text: &Text,
        looked: &Looked,
        parameters: &Parameters,
    ) -> Result<Answer, Refusal> {
        if let Some(fed) = looked.fed() {
            let query = text.saying(fed.query());
            let path = self.settings.path();
            let columns = self.block.tables(path).gives(&query).await?;
            return self.feed((text, fed), (&query, &columns), parameters).await;
        }
        let (text, given) = self.showing(text, looked, parameters).await?;
        self.own(text, &given).await
    }

    /// Adds the rows of `query`, which has these `columns`, as `fed`, which `text` says,
    /// does.
    async fn feed(
        &mut self,
        (text, fed): (&Text, &Fed),
        (query, columns): (&Text, &[Column]),
        parameters: &Parameters,
    ) -> Result<Answer, Refusal> {
        let shown = Shown::new(0, columns);
        let reading = shown.reading(query.as_str().trim().trim_end_matches(';'));
        let rows = self.queried(&query.saying(reading), parameters).await?;
        let text = shown.known(Temporary::before(text.saying(fed.by(&shown.query()))));
        let path = self.settings.path();
        let tables = self.block.tables(path);
        let (text, all) = tables.beside(text, Vec::new(), Side::Shared).await?;
        let mut given = self.given(Side::Own, all).await?;
        given.extend(shown.given(&rows));
        self.own(text, &joined(parameters, given)).await
    }

    /// Changes tables as `text`, which is `defining` something, says.
    async fn define(
        &mut self,
        (text, defining): (&Text, &Defining),
        looked: &Looked,
        parameters: &Parameters,
    ) -> Result<Answer, Refusal> {
        if let Some(derived) = defining.derived() {
            return self.fill(derived, parameters).await;
        }
        if let Some(likened) = defining.likened() {
            return self.liken(likened, parameters).await;
        }
        if defining.verb() == Verb::DropTable {
            // Nobody else has any use for what they hold.
            self.block.temporary.empty(looked.own()).await?;
        }
        self.declare(text.clone(), looked, parameters).await
    }

    /// Makes or changes tables as `text`, of which this was `looked` up, says.
    async fn declare(
        &mut self,
        text: Text,
        looked: &Looked,
        parameters: &Parameters,
    ) -> Result<Answer, Refusal> {
        let path = self.settings.path();
        let tables = self.block.tables(path);
        let (types, lent) = (tables.types(looked).await?, tables.lent(&text).await?);
        if let Some(types) = &types {
            self.learn(types).await?;
        }
        self.block.temporary.borrow(&lent).await?;
        if types.is_some() {
            self.confine(looked).await?;
        }
        self.own(Temporary::before(text), parameters).await
    }

    /// Makes the table that is `derived` of a query, which is asked before it is there.
    async fn fill(
        &mut self,
        derived: Derived<'_>,
        parameters: &Parameters,
    ) -> Result<Answer, Refusal> {
        let query = derived.query();
        let path = self.settings.path();
        let shape = self.block.tables(path).told(&query).await?;
        let catalog = self.block.temporary.catalog();
        let skipped = catalog.and_then(|catalog| derived.skipped(catalog));
        let steps = catalog.map_or_else(|| Ok(Vec::new()), |held| derived.steps(&shape, held))?;
        let mut steps = steps.into_iter();
        let Some(declaring) = steps.next() else {
            return Ok(Answer::declaring(skipped.into_iter().collect()));
        };
        let shown = Shown::new(0, &shape.columns);
        self.learn(&shown).await?;
        let declaring = Temporary::before(declaring);
        let Some(filling) = steps.next() else {
            return self.own(declaring, parameters).await;
        };
        let reading = shown.reading(query.as_str().trim());
        let rows = self.queried(&query.saying(reading), parameters).await?;
        let _made = self.own(declaring, parameters).await?;
        let looked = self.block.temporary.look(&filling)?;
        let Some(fed) = looked.as_ref().and_then(Looked::adds) else {
            return Err(unsupported());
        };
        let filling = shown.known(Temporary::before(filling.saying(fed.by(&shown.query()))));
        self.own(filling, &shown.given(&rows)).await
    }

    /// Makes the table that is `likened` to others.
    async fn liken(
        &mut self,
        likened: Likened<'_>,
        parameters: &Parameters,
    ) -> Result<Answer, Refusal> {
        let catalog = self.block.temporary.catalog();
        if let Some(skipped) = catalog.and_then(|catalog| likened.skipped(catalog)) {
            return Ok(Answer::declaring(vec![skipped]));
        }
        let more = likened.more();
        let mut columns = Vec::new();
        for ((of, _), query) in more.iter().zip(likened.columns()) {
            let said = self.system((of, query), parameters).await?;
            columns.push(said.iter().map(|column| unnumbered(column)).collect());
        }
        let declaring = likened.declaring(&columns);
        let looked = self.block.temporary.look(&declaring)?;
        let looked = looked.ok_or_else(unsupported)?;
        let _made = self.declare(declaring, &looked, parameters).await?;
        for (of, queries) in more {
            for query in queries {
                let told = self.system((of, query), parameters).await?;
                self.each(told.iter().map(|said| likened.saying(said)))
                    .await?;
            }
        }
        Ok(Answer::default())
    }

    /// Does what each of `all` says to the temporary tables.
    async fn each(&mut self, all: impl Iterator<Item = Text>) -> Result<(), Refusal> {
        for text in all {
            let _done = self
                .own(Temporary::before(text), &Parameters::new())
                .await?;
        }
        Ok(())
    }

    /// What the system tells by `query` of the table that is written `of`, wherever that
    /// is.
    async fn system(
        &mut self,
        (of, query): (&str, Text),
        parameters: &Parameters,
    ) -> Result<Vec<String>, Refusal> {
        let reads = query.saying(format!("SELECT * FROM {of}"));
        let answer = if self.block.temporary.look(&reads)?.is_some() {
            self.found(Temporary::before(query), parameters).await?
        } else {
            self.shared((Verb::Select, &query, Asks::Session), parameters)
                .await?
        };
        let rows = answer.rows().iter().filter_map(|row| match &**row {
            [Value::Text(text)] => Some(text.clone()),
            _ => None,
        });
        Ok(rows.collect())
    }

    /// Has the temporary tables know of the domains that a statement names, of which this
    /// was `looked` up.
    async fn confine(&mut self, looked: &Looked) -> Result<(), Refusal> {
        let none = Parameters::new();
        for named in looked.types() {
            let text = Text::sql(Domain::found(named)).within(self.settings.path());
            let asked = (Verb::Select, &text, Asks::Session);
            let found = self.shared(asked, &none).await?;
            let Some(domain) = found.rows().first().and_then(|row| Domain::of(row)) else {
                continue;
            };
            let telling = domain.told();
            let with = (self.company, self.entry);
            let plain = Settings::default();
            let telling = (Verb::Select, &telling, Asks::Session);
            let told = apart(|| self.block.asked(telling, &none, with, &plain)).await?;
            let plain = plain.placed(Cow::Borrowed(&none));
            self.block.temporary.confine(&told, &plain).await?;
        }
        Ok(())
    }

    /// Has the temporary tables know of the enumerated types of what is `shown`.
    async fn learn(&mut self, shown: &Shown) -> Result<(), Refusal> {
        for of in shown.types() {
            self.block.temporary.learn(of).await?;
        }
        Ok(())
    }
}

/// `parameters`, and `more`.
fn joined(parameters: &Parameters, mut more: Parameters) -> Parameters {
    more.extend(
        parameters
            .iter()
            .map(|(name, value)| (name.clone(), value.clone())),
    );
    more
}

/// `column`, as it is written in a `CREATE TABLE`, without the next number of a sequence
/// that the temporary tables do not have.
fn unnumbered(column: &str) -> String {
    let own = column.split_once(" DEFAULT nextval(");
    own.map_or(column, |(own, _)| own).to_owned()
}

fn unsupported() -> Refusal {
    Refusal::new(State::Unsupported, "it is not supported yet")
}
