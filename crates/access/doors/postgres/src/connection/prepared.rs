//! Statements that a connection keeps, and what they take and give.

use std::collections::BTreeMap;

use leaph_sql::{Session, Verb};
use oleaph_client::Shards;
use oleaph_gql::{Parsed, Unfit};
use oleaph_query::{Queries, Text, Value};
use oleaph_shard::NamespaceId;

use crate::frame::{Format, Formats};
use crate::kind::Kind;
use crate::refusal::{Refusal, State};
use crate::reply::{Column, Replies};
use crate::value;

/// A statement, before it has the values of its parameters.
#[derive(Debug)]
pub(super) struct Prepared {
    statement: Statement,
    parameters: Vec<Parameter>,
    columns: Vec<(String, Option<Kind>)>,
}

/// What a statement is.
#[derive(Debug, Clone, PartialEq)]
enum Statement {
    /// There is none in the text.
    Nothing,
    /// It is about the connection.
    Session(Session),
    /// It asks for data, changes data or declares it.
    Data(Verb, Text),
}

/// What a statement asks for, with the values of its parameters by their
/// names.
#[derive(Debug, Clone, Copy)]
pub(super) enum Asked<'a> {
    /// Something of the connection.
    Session(&'a Session),
    /// To do this with the data, as the text says.
    Data(Verb, &'a Text, &'a BTreeMap<String, Value>),
}

/// What a parameter is written as, and what it is used as, if that is known.
#[derive(Debug, Clone, Copy)]
struct Parameter {
    told: Kind,
    wanted: Option<Kind>,
}

impl Prepared {
    /// The one statement in `text`, whose parameters are of the types
    /// numbered `told`, as far as the client says, over what `namespace`
    /// declares.
    ///
    /// # Errors
    ///
    /// When there are more, or it means nothing.
    pub(super) async fn of<S: Shards>(
        (queries, namespace): (&Queries<'_, S>, NamespaceId),
        text: &str,
        told: &[u32],
    ) -> Result<Self, Refusal> {
        let text = match leaph_sql::split(text)?.as_slice() {
            [] => return Ok(Self::bare(Statement::Nothing)),
            [text] => (*text).to_owned(),
            _ => {
                let said = "cannot insert multiple commands into a prepared statement";
                return Err(Refusal::new(State::Syntax, said));
            }
        };
        if let Some(session) = Session::of(&text)? {
            let columns = if let Session::Show(name) = &session {
                vec![(name.clone(), Some(Kind::TEXT))]
            } else {
                Vec::new()
            };
            return Ok(Self {
                columns,
                ..Self::bare(Statement::Session(session))
            });
        }
        let text = Text::counted(text);
        let parsed = match Parsed::of(text.clone()) {
            Err(Unfit::Defining(defining)) => {
                return Ok(Self::bare(Statement::Data(defining.verb(), text)));
            }
            parsed => parsed?,
        };
        let shape = queries.shape(namespace, &parsed).await?;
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
        let parameters = (1..=most).map(|number| {
            let wanted = shape.parameters.get(&number.to_string());
            let wanted = wanted.and_then(Kind::of_type);
            let told = number.checked_sub(1).and_then(|place| told.get(place));
            let told = told.and_then(|oid| Kind::of_oid(*oid));
            Parameter {
                told: told.or(wanted).unwrap_or(Kind::TEXT),
                wanted,
            }
        });
        let columns = shape.columns.iter();
        let columns = columns.map(|(name, ty)| (name.clone(), Kind::of_type(ty)));
        Ok(Self {
            statement: Statement::Data(parsed.verb().unwrap_or(Verb::Select), text),
            parameters: parameters.collect(),
            columns: columns.collect(),
        })
    }

    /// `statement`, which takes and gives nothing.
    const fn bare(statement: Statement) -> Self {
        Self {
            statement,
            parameters: Vec::new(),
            columns: Vec::new(),
        }
    }

    /// What it asks for with `parameters`, if there is a statement at all.
    pub(super) const fn asked<'a>(
        &'a self,
        parameters: &'a BTreeMap<String, Value>,
    ) -> Option<Asked<'a>> {
        match &self.statement {
            Statement::Nothing => None,
            Statement::Session(session) => Some(Asked::Session(session)),
            Statement::Data(verb, text) => Some(Asked::Data(*verb, text, parameters)),
        }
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
        let columns = columns.map(|(place, (name, known))| Column {
            name: name.clone(),
            kind: known.unwrap_or_else(|| kind(place)),
        });
        columns.collect()
    }

    /// Whether it has to run before the types of its columns can be told,
    /// and may do so whether or not its rows are asked for then.
    pub(super) fn is_vague(&self) -> bool {
        let is_query = matches!(self.statement, Statement::Data(Verb::Select, _));
        is_query && self.columns.iter().any(|(_, kind)| kind.is_none())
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

    /// The values of its parameters, which a client wrote in `formats`.
    ///
    /// # Errors
    ///
    /// When there are too few or too many, or one is none of its type.
    pub(super) fn read(
        &self,
        written: &[Option<Vec<u8>>],
        formats: &Formats,
    ) -> Result<Vec<Value>, Refusal> {
        let (count, wanted) = (written.len(), self.parameters.len());
        if count != wanted {
            let said = format!("the statement takes {wanted} parameters, and there are {count}");
            return Err(Refusal::new(State::Protocol, said));
        }
        let each = written.iter().zip(&self.parameters).enumerate();
        let values = each.map(|(place, (bytes, parameter))| {
            let read = |given: &Vec<u8>| {
                let format = formats.at(place);
                value::read(parameter.told, format, given, parameter.wanted)
            };
            bytes.as_ref().map_or(Ok(Value::Null), read)
        });
        values.collect()
    }
}
