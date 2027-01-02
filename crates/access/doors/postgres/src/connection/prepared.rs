//! Statements that a connection keeps, and what they take and give.

use std::collections::BTreeMap;
use std::iter;
use std::sync::Arc;

use leaph_gql::type_check::Type;
use leaph_gql_eval::postgres::SessionZone;
use leaph_sql::{
    CopyStatement, Held, Lock, Passed, Recall, Session, Set, SetFor, SetOf, SetTo, Term, Verb,
};
use oleaph_client::Shards;
use oleaph_doors::Load;
use oleaph_gql::{Asks, Defining, Lent, Parsed, Shape, Unfit, apart, labels};
use oleaph_query::{Path, Queries, Text, Transaction, Value};
use oleaph_shard::SpaceId;
use oleaph_system::Labelled;

use super::copying::Copying;
use super::explain::{self, Explaining};
use super::temporary::{Looked, Named, Shown, Side, Temporary};
use super::weight::{Place, Statements, keep};
use crate::frame::{Format, Formats};
use crate::kind::{Kind, meant, precision};
use crate::refusal::{Refusal, State};
use crate::reply::{Column, Replies};
use crate::value::{self, Filled};

/// How many bytes a statement takes at least.
const LEAST: usize = 1024;

/// A statement, before it has the values of its parameters.
#[derive(Debug)]
pub(super) struct Prepared {
    statement: Statement,
    parameters: Vec<Parameter>,
    columns: Vec<Known>,
    /// Counts what it takes in memory, once it is to be kept.
    #[expect(dead_code, reason = "it counts for as long as it is there")]
    load: Option<Load>,
}

/// What is known of a column before a statement runs.
#[derive(Debug, Clone)]
struct Known {
    name: String,
    kind: Option<Kind>,
    precision: i32,
}

/// A statement that is kept by a name, as `EXECUTE` runs it.
#[derive(Debug)]
pub(super) struct Kept {
    name: String,
    prepared: Arc<Prepared>,
    /// The query that says what its parameters are, if it takes any.
    values: Option<String>,
}

impl Kept {
    /// The query that says what its parameters are, if it takes any.
    pub(super) fn values(&self) -> Option<&str> {
        self.values.as_deref()
    }

    /// The data that it is about, and its parameters, which are `given` as a statement has
    /// them, by clocks that are set to `zone`.
    ///
    /// # Errors
    ///
    /// When there are too few or too many, or one is none of its type.
    pub(super) fn take(
        &self,
        given: &[Value],
        zone: Option<&SessionZone>,
    ) -> Result<(&Data, Vec<Value>), Refusal> {
        let written = given.iter().map(|value| {
            let kind = Kind::of_values(iter::once(value));
            let mut out = Vec::new();
            let filled = value::write(kind, Format::Text, (value, 0), None, &mut out)?;
            Ok((filled == Filled::Value).then_some(out))
        });
        let written: Vec<_> = written.collect::<Result<_, Refusal>>()?;
        let by = Giver::Execute(&self.name);
        let values = self.prepared.read(by, (&written, &Formats::TEXT), zone)?;
        let data = self.prepared.about().ok_or_else(unkept)?;
        Ok((data, values))
    }
}

/// That a statement is none that is prepared by name.
pub(super) fn unkept() -> Refusal {
    let said = "PREPARE takes a statement that reads or changes data";
    Refusal::new(State::Syntax, said)
}

/// What a statement is.
#[derive(Debug)]
enum Statement {
    /// There is none in the text.
    Nothing,
    /// It is about the connection.
    Session(Session),
    /// It asks for data, changes data or declares it.
    Data(Data),
    /// It sends rows, or has the client send them.
    Copy(Arc<Copying>),
    /// It runs one that is kept, with what a query says its parameters are.
    Execute(Kept),
    /// It keeps the rows of a query under a name, so long.
    Declare((String, Held), Arc<Prepared>),
    /// It tells how this is answered.
    Explain(Explaining, Box<Data>),
}

/// A statement about data.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Data {
    verb: Verb,
    text: Text,
    /// The query of the view that it makes, if it makes one.
    view: Option<String>,
    asks: Asks,
    sets: Vec<Set>,
    locks: Vec<Lock>,
    recalls: Vec<Recall>,
}

/// What a statement asks for, with the values of its parameters by their
/// names.
#[derive(Debug, Clone, Copy)]
pub(super) enum Asked<'a> {
    /// Something of the connection.
    Session(&'a Session),
    /// To do this with the data.
    Data(&'a Data, &'a BTreeMap<String, Value>),
    /// To run this, with the values that a query says, if it takes any.
    Execute(&'a Kept),
    /// To keep the rows of this under a name, so long.
    Declare(
        &'a (String, Held),
        (&'a Arc<Prepared>, &'a BTreeMap<String, Value>),
    ),
    /// To tell how this is answered.
    Explain(Explaining, (&'a Data, &'a BTreeMap<String, Value>)),
}

/// What a parameter is written as, and what it is used as, if that is known.
#[derive(Debug, Clone, Copy)]
struct Parameter {
    told: Kind,
    wanted: Option<Kind>,
}

impl Data {
    /// What it does.
    pub(super) const fn verb(&self) -> Verb {
        self.verb
    }

    /// It, as it is written.
    pub(super) const fn text(&self) -> &Text {
        &self.text
    }

    /// What it may ask that neither its parameters nor the data say.
    pub(super) const fn asks(&self) -> Asks {
        self.asks
    }

    /// What it does with locks before it is asked.
    pub(super) fn locks(&self) -> &[Lock] {
        &self.locks
    }

    /// What it asks of the numbers that sequences gave to the connection.
    pub(super) fn recalls(&self) -> &[Recall] {
        &self.recalls
    }

    /// The settings that it changes once it is done, with their new values,
    /// or none for what they are at first, and for how long.
    pub(super) fn sets(
        &self,
        parameters: &BTreeMap<String, Value>,
    ) -> impl Iterator<Item = (&str, Option<String>, (SetOf, Term))> {
        self.sets.iter().map(|set| {
            let value = match &set.to {
                SetTo::Text(text) => Some(text.clone()),
                SetTo::Parameter(name) => match parameters.get(name) {
                    Some(Value::Text(text)) => Some(text.clone()),
                    _ => None,
                },
                SetTo::First | _ => None,
            };
            let term = match &set.term {
                SetFor::Said(term) => *term,
                SetFor::Parameter(name) => match parameters.get(name) {
                    Some(Value::Bool(true)) => Term::Transaction,
                    _ => Term::Connection,
                },
            };
            (set.name.as_str(), value, (set.of, term))
        })
    }
}

/// What says which tables there are, and where one is looked for that does not say
/// its schema.
#[derive(Debug)]
pub(super) struct Tables<'b, 'a, S> {
    of: Over<'b, 'a, S>,
    /// Those of the connection.
    temporary: &'b Temporary,
    path: Path,
}

/// What has the tables.
#[derive(Debug)]
pub(super) enum Over<'b, 'a, S> {
    /// A space, as far as the client sees it.
    Of(&'b Queries<'a, S>, SpaceId),
    /// A transaction, which may have declared some itself.
    Within(&'b Transaction<'a, S>),
}

impl<'b, 'a, S: Shards> Tables<'b, 'a, S> {
    /// The `temporary` ones and those of `of`, looked for in `path`.
    pub(super) const fn new((of, temporary): (Over<'b, 'a, S>, &'b Temporary), path: Path) -> Self {
        Self {
            of,
            temporary,
            path,
        }
    }

    /// `text`, whose rows are counted, where its names are looked for so.
    fn read(&self, text: String) -> Text {
        Text::counted(text).within(self.path.clone())
    }

    /// What `parsed` takes and gives over those that are of `side`.
    async fn shape(&self, parsed: &Parsed, side: Side) -> Result<Shape, Refusal> {
        Ok(match &self.of {
            _ if side == Side::Own => self.temporary.shape(parsed).await?,
            Over::Of(client, space) => client.shape(*space, parsed).await?,
            Over::Within(transaction) => transaction.shape(parsed).await?,
        })
    }

    /// What `text`, which reads as `parsed`, takes and gives over them.
    async fn shape_of(&self, text: &Text, parsed: &Parsed) -> Result<Shape, Refusal> {
        let Some(looked) = self.temporary.look(text)? else {
            return self.shape(parsed, Side::Shared).await;
        };
        let (text, _) = self.shown(text, &looked).await?;
        self.shape(&self.parsed(&text)?, looked.side()).await
    }

    /// What `text` says.
    fn parsed(&self, text: &Text) -> Result<Parsed, Unfit> {
        Parsed::in_room(text, &self.temporary.room())
    }

    /// What the query `text` takes and gives.
    pub(super) async fn told(&self, text: &Text) -> Result<Shape, Refusal> {
        self.shape_of(text, &self.parsed(text)?).await
    }

    /// The columns of what the query `text` gives.
    pub(super) async fn gives(&self, text: &Text) -> Result<Vec<leaph_sql::Column>, Refusal> {
        Ok(self.told(text).await?.columns)
    }

    /// A value of each enumerated type that a statement names, of which this was `looked` up,
    /// if it names any.
    pub(super) async fn types(&self, looked: &Looked) -> Result<Option<Shown>, Refusal> {
        let types = looked
            .types()
            .map(|named| format!("NULL::{}", named.spelt()));
        let types = types.collect::<Vec<_>>();
        if types.is_empty() {
            return Ok(None);
        }
        let query = self.read(format!("SELECT {}", types.join(", ")));
        let shape = self.shape(&self.parsed(&query)?, Side::Shared).await;
        let shape = shape.map_err(Refusal::elsewhere)?;
        Ok(Some(Shown::new(0, &shape.columns)))
    }

    /// `text`, of which this was `looked` up, as it is asked where it is done, and the
    /// tables that it is shown there.
    pub(super) async fn shown(
        &self,
        text: &Text,
        looked: &Looked,
    ) -> Result<(Text, Vec<(Named, Shown)>), Refusal> {
        let (mut text, elsewhere) = match looked.side() {
            Side::Shared | Side::Both => (text.clone(), Side::Own),
            Side::Own => (Temporary::before(text.clone()), Side::Shared),
        };
        looked.is_of_one_side()?;
        if elsewhere == Side::Shared
            && let Some(types) = self.types(looked).await?
        {
            text = types.known(text);
        }
        let tables = looked.shown().cloned().collect();
        self.beside(text, tables, elsewhere).await
    }

    /// `text`, as it is asked where the `tables` are not that it reads, which are of the side
    /// `of`, and those that it is shown there: also those that functions read which it calls.
    pub(super) async fn beside(
        &self,
        mut text: Text,
        mut tables: Vec<Named>,
        of: Side,
    ) -> Result<(Text, Vec<(Named, Shown)>), Refusal> {
        if of == Side::Shared {
            // Whatever is asked there knows of them by itself.
            let lent = self.lent(&text).await?;
            let read = lent.sources().into_iter();
            let read = read.map(|name| Named::of(name.as_str()));
            let read: Vec<_> = read.filter(|named| !tables.contains(named)).collect();
            tables.extend(read);
            text = text.borrowing(lent);
        }
        let mut all = Vec::new();
        for (place, named) in (1..).zip(tables) {
            let rows = self.read(format!("SELECT * FROM {}", named.spelt()));
            let shape = self.shape(&self.parsed(&rows)?, of).await;
            let shape = shape.map_err(Refusal::elsewhere)?;
            let shown = Shown::new(place, &shape.columns);
            text = shown.beside(text, &named);
            all.push((named, shown));
        }
        Ok((text, all))
    }

    /// The functions of the space that `text` calls, and the types of it that it names.
    pub(super) async fn lent(&self, text: &Text) -> Result<Lent, Refusal> {
        Ok(match &self.of {
            Over::Of(client, space) => client.lent(*space, text).await?,
            Over::Within(transaction) => transaction.lent(text).await?,
        })
    }
}

/// Who gives a statement the values of its parameters.
#[derive(Debug, Clone, Copy)]
pub(super) enum Giver<'n> {
    /// Nobody: it came without any.
    Nobody,
    /// `Bind`, for the prepared statement of this name.
    Bind(&'n str),
    /// `EXECUTE`, for the prepared statement of this name.
    Execute(&'n str),
}

impl Giver<'_> {
    /// That it gave `count` values where the statement takes `wanted`.
    fn miscounted(self, count: usize, wanted: usize) -> Refusal {
        match self {
            Self::Nobody => Refusal::new(State::NoParameter, "there is no parameter $1"),
            Self::Bind(name) => {
                let said = format!(
                    "bind message supplies {count} parameters, but prepared statement \"{name}\" \
                     requires {wanted}"
                );
                Refusal::new(State::Protocol, said)
            }
            Self::Execute(name) => {
                let said = format!("wrong number of parameters for prepared statement \"{name}\"");
                let detail = format!("Expected {wanted} parameters but got {count}.");
                Refusal::new(State::Syntax, said).because(detail)
            }
        }
    }
}

impl Prepared {
    /// The one statement in `sent`, whose parameters are of the types
    /// numbered `told`, as far as the client says, over `tables`.
    ///
    /// # Errors
    ///
    /// When there are more, or it means nothing.
    pub(super) async fn of<S: Shards>(
        tables: Tables<'_, '_, S>,
        sent: &str,
        told: &[u32],
    ) -> Result<Self, Refusal> {
        let mut statements = Statements::of(sent, &tables.temporary.room())?;
        let Some(one) = statements.next() else {
            return Ok(Self::bare(Statement::Nothing));
        };
        if statements.next().is_some() {
            let said = "cannot insert multiple commands into a prepared statement";
            return Err(Refusal::new(State::Syntax, said));
        }
        let (text, place) = one.placed(sent);
        if let Some(session) = Session::of(&text).map_err(|why| place.refused(why))? {
            if let Session::Declare { name, held, query } = session {
                let of = place.of_rest(&text, &query);
                let query = Self::data(&tables, tables.read(query), told).await;
                let query = query.map_err(|why| of.refused(why))?;
                return Self::declare((name, held), query);
            }
            if let Session::Explain {
                outcome,
                format,
                statement,
            } = session
            {
                let rest = place.of_rest(&text, &statement);
                let of = Self::data(&tables, tables.read(statement), told).await;
                let of = of.map_err(|why| rest.refused(why))?;
                return Self::explain(Explaining::new(outcome, format), of);
            }
            let columns = if let Session::Show(name) = &session {
                vec![Known {
                    name: name.clone(),
                    kind: Some(Kind::TEXT),
                    precision: -1,
                }]
            } else {
                Vec::new()
            };
            return Ok(Self {
                columns,
                ..Self::bare(Statement::Session(session))
            });
        }
        if let Some(copy) = CopyStatement::of(&text).map_err(|why| place.refused(why))? {
            let of = place.of_rest(&text, &copy.query());
            let copied = Self::copy(&tables, copy).await;
            return copied.map_err(|why| of.refused(why));
        }
        let data = Self::data(&tables, tables.read(text), told).await;
        data.map_err(|why| place.refused(why))
    }

    /// What keeps the rows of `query` as `name`.
    fn declare(cursor: (String, Held), query: Self) -> Result<Self, Refusal> {
        if query.about().map(Data::verb) != Some(Verb::Select) {
            let said = "DECLARE CURSOR takes a query";
            return Err(Refusal::new(State::Syntax, said));
        }
        let parameters = query.parameters.clone();
        let query = Arc::new(query);
        let statement = Statement::Declare(cursor, query);
        Ok(Self {
            parameters,
            ..Self::bare(statement)
        })
    }

    /// What tells how `of` is answered, as `explaining` says.
    fn explain(explaining: Explaining, of: Self) -> Result<Self, Refusal> {
        let Statement::Data(data) = of.statement else {
            return Err(unplanned());
        };
        if !explain::is_planned(data.verb) {
            return Err(unplanned());
        }
        Ok(Self {
            statement: Statement::Explain(explaining, Box::new(data)),
            parameters: of.parameters,
            columns: vec![Known {
                name: explain::COLUMN.to_owned(),
                kind: Some(explaining.kind()),
                precision: -1,
            }],
            load: None,
        })
    }

    /// The `COPY` that `copy` is, over `tables`.
    async fn copy<S: Shards>(
        tables: &Tables<'_, '_, S>,
        copy: CopyStatement,
    ) -> Result<Self, Refusal> {
        let copy = Self::of_given(tables, copy).await?;
        let query = Self::data(tables, tables.read(copy.query()), &[]).await?;
        let Statement::Data(data) = query.statement else {
            return Ok(query);
        };
        if !query.parameters.is_empty() {
            let said = "COPY takes no parameters";
            return Err(Refusal::new(State::Syntax, said));
        }
        let columns = query.columns.into_iter();
        let mut columns: Vec<_> = columns.map(|known| (known.name, known.kind)).collect();
        let names: Vec<_> = columns.iter().map(|(name, _)| name.clone()).collect();
        if let Some(added) = copy.insert_one(&names) {
            // An end of an edge is given by its key, and read as an id.
            let added = Self::data(tables, tables.read(added), &[]).await?;
            let each = added.parameters.iter().map(|one| one.wanted);
            for ((_, kind), wanted) in columns.iter_mut().zip(each) {
                *kind = wanted;
            }
        }
        let copying = Copying::new((copy, data), columns.into_iter(), &tables.path)?;
        Ok(Self::bare(Statement::Copy(Arc::new(copying))))
    }

    /// `copy`, which leaves out the columns of its table that are worked out from others.
    async fn of_given<S: Shards>(
        tables: &Tables<'_, '_, S>,
        copy: CopyStatement,
    ) -> Result<CopyStatement, Refusal> {
        if copy.table().is_none() {
            return Ok(copy);
        }
        let shape = tables.told(&tables.read(copy.query())).await?;
        let names = shape.columns.into_iter().map(|column| column.name);
        let (computed, given): (Vec<_>, Vec<_>) =
            names.partition(|name| shape.computed.contains(name));
        let Some(name) = computed.first() else {
            return Ok(copy);
        };
        let of_given = copy.clone().of_columns(given);
        if of_given == copy {
            // It names its columns.
            let said = format!("column \"{name}\" is a generated column");
            return Err(Refusal::new(State::BadPosition, said));
        }
        Ok(of_given)
    }

    /// The statement about data that `text` is, as [`of`](Self::of).
    async fn data<S: Shards>(
        tables: &Tables<'_, '_, S>,
        text: Text,
        told: &[u32],
    ) -> Result<Self, Refusal> {
        let kinds = told.iter().map(|oid| Kind::of_oid(*oid));
        let text = text.typed(kinds.map(|kind| meant(kind?)));
        let parsed = match tables.parsed(&text) {
            Err(Unfit::Defining(defining)) => {
                return Self::defining(tables, (&defining, text), told).await;
            }
            Err(Unfit::Granting(permitting)) => return Ok(Self::silent(permitting.verb(), text)),
            parsed => parsed?,
        };
        let shape = tables.shape_of(&text, &parsed).await?;
        // They have numbers, and one that is left out is of no known type.
        let numbers = shape.parameters.keys();
        let numbers = numbers.map(|name| name.parse::<u16>().ok().filter(|number| *number > 0));
        let numbers: Option<Vec<_>> = numbers.collect();
        let most = numbers.map(|numbers| numbers.into_iter().max().unwrap_or(0));
        let most = most.ok_or_else(|| {
            Refusal::new(
                State::Syntax,
                "parameters are $1, $2 and so on, up to $65535",
            )
        })?;
        let most = usize::from(most).max(told.len());
        let labelled = |kind: Kind, ty: &Type| {
            let since = labels(ty).and_then(|name| shape.labelled.get(name));
            let of = since.and_then(|since| Labelled::since(*since));
            of.map_or(kind, |of| kind.labelled(of))
        };
        let parameters = (1..=most).map(|number| {
            let wanted = shape.parameters.get(&number.to_string());
            let wanted = wanted.and_then(|ty| Some(labelled(Kind::of_type(ty)?, ty)));
            let told = number.checked_sub(1).and_then(|place| told.get(place));
            let told = told.and_then(|oid| Kind::of_oid(*oid));
            Parameter {
                told: told.or(wanted).unwrap_or(Kind::TEXT),
                wanted,
            }
        });
        let columns = shape.columns.iter();
        let columns = columns.map(|column| Known {
            name: column.name.clone(),
            kind: Kind::of_column(column).map(|kind| labelled(kind, &column.value_type)),
            precision: precision(&column.value_type),
        });
        Ok(Self {
            statement: Statement::Data(Data {
                verb: parsed.verb().unwrap_or(Verb::Select),
                text,
                view: None,
                asks: shape.asks,
                sets: parsed.sets().to_vec(),
                locks: parsed.locks().to_vec(),
                recalls: parsed.recalls().to_vec(),
            }),
            parameters: parameters.collect(),
            columns: columns.collect(),
            load: None,
        })
    }

    /// `text`, which is `defining` something, and gives nothing.
    async fn defining<S: Shards>(
        tables: &Tables<'_, '_, S>,
        (defining, text): (&Defining, Text),
        told: &[u32],
    ) -> Result<Self, Refusal> {
        let mut silent = Self::silent(defining.verb(), text.clone());
        if let (Some(_), Statement::Data(data)) = (defining.likened(), &mut silent.statement) {
            // The system tells what others are like, by where names are looked for.
            data.asks = Asks::Session;
        }
        if let (Some(query), Statement::Data(data)) = (defining.viewed(), &mut silent.statement) {
            data.view = Some(query.to_owned());
        }
        let Some(derived) = defining.derived() else {
            return Ok(silent);
        };
        // It takes what its query does, which may ask about the session by a view.
        let asked = derived.query();
        let place = Place::of(text.as_str()).of_rest(text.as_str(), asked.as_str());
        let query = apart(|| Self::data(tables, asked, told)).await;
        let query = query.map_err(|why| place.refused(why))?;
        if let (Statement::Data(data), Some(of)) = (&mut silent.statement, query.about()) {
            data.asks = of.asks;
        }
        silent.parameters = query.parameters;
        Ok(silent)
    }

    /// `text`, which does `verb` and takes and gives nothing.
    fn silent(verb: Verb, text: Text) -> Self {
        Self::bare(Statement::Data(Data {
            verb,
            asks: Asks::of(&text),
            text,
            view: None,
            sets: Vec::new(),
            locks: Vec::new(),
            recalls: Vec::new(),
        }))
    }

    /// `statement`, which takes and gives nothing.
    const fn bare(statement: Statement) -> Self {
        Self {
            statement,
            parameters: Vec::new(),
            columns: Vec::new(),
            load: None,
        }
    }

    /// It, counted by `load` for as long as anything keeps it, where its text
    /// has so many bytes.
    ///
    /// # Errors
    ///
    /// When there is no room for it.
    pub(super) fn counted(self, text: usize, mut load: Load) -> Result<Self, Refusal> {
        let columns = self.columns.iter().map(|column| column.name.len());
        let columns = columns.map(|name| name.saturating_add(size_of::<Known>()));
        let parameters = self.parameters.len().saturating_mul(size_of::<Parameter>());
        // The text is there twice where it is about more than the connection.
        let bytes = columns
            .fold(text.saturating_mul(2), usize::saturating_add)
            .saturating_add(parameters)
            .saturating_add(LEAST);
        keep(&mut load, bytes, "the statement")?;
        Ok(Self {
            load: Some(load),
            ..self
        })
    }

    /// What it asks for with `parameters`, if there is a statement at all.
    pub(super) fn asked<'a>(
        &'a self,
        parameters: &'a BTreeMap<String, Value>,
    ) -> Option<Asked<'a>> {
        match &self.statement {
            // Its rows go another way.
            Statement::Nothing | Statement::Copy(_) => None,
            Statement::Session(session) => Some(Asked::Session(session)),
            Statement::Data(data) => Some(Asked::Data(data, parameters)),
            Statement::Execute(kept) => Some(Asked::Execute(kept)),
            Statement::Declare(cursor, query) => Some(Asked::Declare(cursor, (query, parameters))),
            Statement::Explain(explaining, data) => {
                Some(Asked::Explain(*explaining, (data, parameters)))
            }
        }
    }

    /// The `COPY` that it is, if it is one.
    pub(super) const fn copying(&self) -> Option<&Arc<Copying>> {
        match &self.statement {
            Statement::Copy(copying) => Some(copying),
            Statement::Nothing
            | Statement::Session(_)
            | Statement::Data(_)
            | Statement::Execute(_)
            | Statement::Declare(..)
            | Statement::Explain(..) => None,
        }
    }

    /// The statement about data that it is or runs, if it is one.
    pub(super) fn about(&self) -> Option<&Data> {
        match &self.statement {
            Statement::Data(data) => Some(data),
            Statement::Execute(kept) => kept.prepared.about(),
            Statement::Nothing
            | Statement::Session(_)
            | Statement::Copy(_)
            | Statement::Declare(..)
            | Statement::Explain(..) => None,
        }
    }

    /// The words that what goes wrong as it runs is found in, if they came with it.
    pub(super) fn words(&self) -> Option<&str> {
        match &self.statement {
            Statement::Data(data) => data.view.as_deref().or_else(|| Some(data.text.as_str())),
            Statement::Explain(_, data) => Some(data.text.as_str()),
            Statement::Session(Session::Prepare { statement, .. }) => Some(statement),
            Statement::Declare(_, of) => of.words(),
            Statement::Nothing
            | Statement::Session(_)
            | Statement::Copy(_)
            | Statement::Execute(_) => None,
        }
    }

    /// It, where the rows that it sends of a cursor are of the columns that
    /// `kept` says for the name of that.
    pub(super) fn fetching<'k>(
        &self,
        kept: impl FnOnce(&str) -> Option<&'k [Column]>,
    ) -> Option<Self> {
        let Statement::Session(session) = &self.statement else {
            return None;
        };
        let Session::Fetch {
            name,
            passed: Passed::Sent,
            ..
        } = session
        else {
            return None;
        };
        let columns = kept(name)?.iter().map(|column| Known {
            name: column.name.clone(),
            kind: Some(column.kind),
            precision: column.precision,
        });
        Some(Self {
            columns: columns.collect(),
            ..Self::bare(Statement::Session(session.clone()))
        })
    }

    /// It, where one that it runs is one of those that are `kept` by name.
    ///
    /// # Errors
    ///
    /// Those of `kept`.
    pub(super) fn among<'k>(
        self,
        kept: impl FnOnce(&str) -> Result<&'k Arc<Self>, Refusal>,
    ) -> Result<Self, Refusal> {
        let Statement::Session(Session::Execute { name, values }) = self.statement else {
            return Ok(self);
        };
        let kept = Arc::clone(kept(&name)?);
        Ok(Self {
            columns: kept.columns.clone(),
            parameters: Vec::new(),
            statement: Statement::Execute(Kept {
                name,
                prepared: kept,
                values,
            }),
            load: None,
        })
    }

    /// Its columns. One whose type cannot be told before it runs is of text:
    /// a table that is not declared may keep anything.
    pub(super) fn columns(&self) -> Vec<Column> {
        self.columns_of(|_| Kind::TEXT)
    }

    /// Its columns, where `kind` says the type of the one at a place that
    /// cannot be told otherwise.
    pub(super) fn columns_of(&self, kind: impl Fn(usize) -> Kind) -> Vec<Column> {
        let columns = self.columns.iter().enumerate();
        let columns = columns.map(|(place, known)| Column {
            name: known.name.clone(),
            kind: known.kind.unwrap_or_else(|| kind(place)),
            precision: known.precision,
        });
        columns.collect()
    }

    /// Whether it has to run before the types of its columns can be told,
    /// and may do so whether or not its rows are asked for then.
    pub(super) fn is_vague(&self) -> bool {
        let is_query = self.about().is_some_and(|data| data.verb == Verb::Select);
        is_query && self.columns.iter().any(|known| known.kind.is_none())
    }

    /// Tells `replies` what it takes and gives.
    pub(super) fn describe(&self, replies: &mut Replies) {
        let parameters: Vec<_> = self.parameters.iter().map(|one| one.told).collect();
        replies.parameters(&parameters);
        let columns = self.columns();
        if columns.is_empty() {
            replies.no_columns();
        } else {
            replies.columns(&columns, |_| Format::Text);
        }
    }

    /// The values of its parameters, which a client whose clocks are set to
    /// `zone` wrote in `formats`.
    ///
    /// # Errors
    ///
    /// When there are too few or too many, or one is none of its type.
    pub(super) fn read(
        &self,
        giver: Giver<'_>,
        (written, formats): (&[Option<Vec<u8>>], &Formats),
        zone: Option<&SessionZone>,
    ) -> Result<Vec<Value>, Refusal> {
        let (count, wanted) = (written.len(), self.parameters.len());
        if count != wanted {
            return Err(giver.miscounted(count, wanted));
        }
        let each = written.iter().zip(&self.parameters).enumerate();
        let values = each.map(|(place, (bytes, parameter))| {
            let read = |given: &Vec<u8>| {
                let format = formats.at(place);
                value::read((parameter.told, parameter.wanted), format, given, zone)
            };
            bytes.as_ref().map_or(Ok(Value::Null), read)
        });
        values.collect()
    }
}

/// That there is nothing to tell of how a statement is answered.
fn unplanned() -> Refusal {
    let said = "EXPLAIN takes a statement that reads or changes data";
    Refusal::new(State::Syntax, said)
}
