//! A whole query, answered where all of the graph is.
//!
//! Rows go from part to part of a graph because no part has all of it. One
//! that does takes a [`Question`] instead: it carries out every step with
//! the rows column by column, and hands back the last rows alone.
//!
//! ```text
//! question = asked seen
//! seen     = u8                  whether that is not all of the graph
//!            visible?
//! ```

use std::error::Error;
use std::io;
use std::sync::Arc;

use oleaph_codec::{DecodeError, Reader};

use crate::catalog::permit::visible::Visible;
use crate::parsed::Unfit;
use crate::parsed::prepared::Prepared;
use crate::plan::given::Given;
use crate::plan::lower::Lowered;
use crate::row::Row;
use crate::run::batch::{Effort, batched};
use crate::run::graph::Graph;
use crate::run::{Broken, Run};
use crate::spread::apart::Apart;
use crate::spread::asked::Asked;
use crate::spread::carried::Carried;
use crate::spread::details::Details;
use crate::spread::tallied::Tallied;
use crate::spread::viewed::{Known, Viewed};
use oleaph_shares::Room;

/// A query, for whoever holds all of the graph.
#[derive(Debug, Clone, PartialEq)]
pub struct Question {
    asked: Asked,
    /// What is seen of the graph, if not all of it.
    seen: Option<Visible>,
}

impl Question {
    /// All of the query `asked`.
    pub(crate) const fn new(asked: Asked) -> Self {
        Self { asked, seen: None }
    }

    /// It, for whoever sees what is `visible` of the graph.
    pub(crate) fn seen_as(self, visible: Visible) -> Self {
        let seen = Some(visible);
        Self { seen, ..self }
    }

    /// Its bytes.
    ///
    /// # Errors
    ///
    /// When it is longer than a length can say, or a value in it has no
    /// bytes.
    pub fn encode(&self) -> io::Result<Vec<u8>> {
        let mut out = Vec::new();
        self.write(&mut out)?;
        Ok(out)
    }

    /// The question that `bytes` are.
    ///
    /// # Errors
    ///
    /// [`DecodeError`] when they are none.
    pub fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        let mut reader = Reader::new(bytes);
        let question = Self::read(&mut reader)?;
        reader.finish()?;
        Ok(question)
    }

    /// Appends its bytes.
    pub(super) fn write(&self, out: &mut Vec<u8>) -> io::Result<()> {
        self.asked.encode(out)?;
        out.push(u8::from(self.seen.is_some()));
        if let Some(seen) = &self.seen {
            seen.encode(out)?;
        }
        Ok(())
    }

    /// Reads what [`Self::write`] wrote.
    pub(super) fn read(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let asked = Asked::decode(reader)?;
        let seen = match reader.read::<u8>()? {
            0 => None,
            1 => Some(Visible::decode(reader)?),
            other => return Err(DecodeError::Tag(other)),
        };
        Ok(Self { asked, seen })
    }
}

/// What is seen of the graph, if not all of it, and what the query goes by there.
pub(super) type Seen = Option<(Visible, Known)>;

/// A [`Question`] whose plan is made.
#[derive(Debug)]
pub struct Posed {
    prepared: Arc<Prepared>,
    given: Given,
    seen: Seen,
    /// The memory that each answer takes as much of.
    room: Room,
}

/// What became of a [`Posed`] question.
#[derive(Debug)]
#[expect(clippy::exhaustive_enums, reason = "it is answered or not")]
pub enum Told {
    /// The rows it comes to, or that whoever asked is to see to it.
    Answered(Carried),
    /// It takes more than it was to.
    TooMuch,
}

impl Posed {
    /// `question`, ready to be answered.
    ///
    /// # Errors
    ///
    /// [`Unfit`] when it cannot be asked.
    pub fn new(question: Question) -> Result<Self, Unfit> {
        let Question { asked, seen } = question;
        let prepared = asked.prepared()?;
        let known = || Known::new(asked.mark(), prepared.lowered.layouts.clone());
        let seen = seen.map(|visible| (visible, known()));
        Ok(Self {
            prepared,
            given: asked.given().clone(),
            seen,
            room: Room::default(),
        })
    }

    /// The same, each answer to which takes its memory of what `room` does. Where
    /// it finds none, whoever asked is to see to it.
    #[must_use]
    pub fn in_room(self, room: Room) -> Self {
        Self { room, ..self }
    }

    /// Its plan, the values of its parameters, and what is seen of the graph.
    pub(super) fn into_parts(self) -> (Arc<Prepared>, Given, Seen) {
        (self.prepared, self.given, self.seen)
    }

    /// Its answer in `graph`, all of which is there, for no more than
    /// `effort`.
    ///
    /// It never says that the query fails: whoever asked finds out why. The
    /// answer, the order of its rows included, depends on nothing but the
    /// question and the graph.
    ///
    /// # Errors
    ///
    /// Why the graph could not be read.
    pub async fn answer<E, G>(&self, graph: &G, effort: Effort) -> Result<Told, E>
    where
        E: Error + Send,
        G: Graph<Error = Apart<E>>,
    {
        let graph = Tallied::new(graph);
        let told = match &self.seen {
            None => self.answered(&graph, effort).await?,
            Some((visible, known)) => {
                let viewed = Viewed::part(visible, known, &graph);
                self.answered(&viewed, effort).await?
            }
        };
        Ok(match told {
            Told::Answered(carried) => Told::Answered(carried.reading(graph.rows())),
            Told::TooMuch => Told::TooMuch,
        })
    }

    /// As [`Self::answer`], in `graph` as it is seen.
    async fn answered<E, G>(&self, graph: &G, effort: Effort) -> Result<Told, E>
    where
        E: Error + Send,
        G: Graph<Error = Apart<E>>,
    {
        match self.found(graph, effort).await {
            Ok(carried) => Ok(Told::Answered(carried)),
            Err(Broken::Unread(Apart::Unread(error))) => Err(error),
            Err(Broken::TooMuch) => Ok(Told::TooMuch),
            Err(_) => Ok(Told::Answered(Carried::declined())),
        }
    }

    async fn found<E, G>(&self, graph: &G, effort: Effort) -> Result<Carried, Broken<Apart<E>>>
    where
        E: Error + Send,
        G: Graph<Error = Apart<E>>,
    {
        let Lowered { plan, layouts, .. } = &self.prepared.lowered;
        let run = Run::new(graph, layouts.clone()).given(self.given.clone());
        let mut run = run.in_room(&self.room.another());
        let began = vec![Row::default()];
        let rows = batched(&mut run, &plan.steps, began, &effort).await?;
        // Whoever goes by an old catalog is to learn of it.
        let mark = match run.mark() {
            Some(mark) => mark,
            None => graph.listing(&[]).await.map_err(Broken::Unread)?.mark,
        };
        let mut shown = Vec::new();
        for row in &rows {
            let columns = plan.columns.iter();
            shown.extend(columns.map(|(_, slot)| row.held(*slot).value()));
        }
        let details = Details::of(graph, layouts.clone(), shown.into_iter()).await;
        let details = details.map_err(|error| Broken::Unread(Apart::Unread(error)))?;
        Ok(Carried::done(rows, mark, details))
    }
}
