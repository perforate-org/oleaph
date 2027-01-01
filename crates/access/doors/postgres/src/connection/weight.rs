//! How much memory that takes which a connection keeps.

use std::vec;

use oleaph_doors::Load;
use oleaph_gql::Lease;
use oleaph_gql::{Answer, weight};
use oleaph_query::{Room, Value};

use crate::refusal::Refusal;

/// Has `load` count `what`, which takes so many `bytes`.
///
/// # Errors
///
/// When there is no room for it.
pub(super) fn keep(load: &mut Load, bytes: usize, what: &str) -> Result<(), Refusal> {
    load.hold(bytes).map_err(|_| Refusal::crowded(what))
}

/// About how many bytes the rows of `answer` take.
pub(super) fn of_answer(answer: &Answer) -> usize {
    let rows = answer.rows().iter().map(of_values);
    let rows = rows.map(|row| row.saturating_add(size_of::<Vec<Value>>()));
    rows.fold(0, usize::saturating_add)
}

/// The same of `values`.
pub(super) fn of_values<'v>(values: impl IntoIterator<Item = &'v Value>) -> usize {
    let values = values.into_iter().map(weight);
    values.fold(0, usize::saturating_add)
}

/// About how many bytes a statement takes beside its text, where many come in one.
const EACH: usize = 128;

/// One statement of a text that may have more.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct One {
    text: String,
    /// The byte of the whole text that it starts at.
    start: usize,
    /// How many characters come before it there.
    before: usize,
}

impl One {
    /// What it says.
    pub(super) fn text(&self) -> &str {
        &self.text
    }

    /// `why` it is refused, by where that is in the whole text, where `why` says
    /// where in this statement it is.
    pub(super) fn refused(&self, why: Refusal) -> Refusal {
        why.after(self.before)
    }

    /// The same where it was found in `about`, a part of this statement, if that is there.
    pub(super) fn refused_about(&self, about: Option<&str>, why: Refusal) -> Refusal {
        self.refused(match about {
            Some(about) => Place::of(&self.text)
                .of_rest(&self.text, about)
                .refused(why),
            None => why.elsewhere(),
        })
    }

    /// What it says, and where in `sent`, the whole text, that is.
    pub(super) fn placed(self, sent: &str) -> (String, Place<'_>) {
        let start = Some(self.start);
        (self.text, Place { sent, start })
    }
}

/// Where in a text that a client sent a statement is, if it is there.
#[derive(Debug, Clone, Copy)]
pub(super) struct Place<'t> {
    sent: &'t str,
    /// The byte that it starts at.
    start: Option<usize>,
}

impl<'t> Place<'t> {
    /// Where `sent` itself is.
    pub(super) const fn of(sent: &'t str) -> Self {
        let start = Some(0);
        Self { sent, start }
    }

    /// Where the statement `rest` is, which the one here, `text`, is about: the last thing that it
    /// says of any length.
    pub(super) fn of_rest(self, text: &str, rest: &str) -> Self {
        let before = text.rfind(rest);
        let start = self.start.zip(before);
        let start = start.map(|(start, length)| start.saturating_add(length));
        Self { start, ..self }
    }

    /// `why` the statement is refused, by where in the whole text that is.
    pub(super) fn refused(self, why: impl Into<Refusal>) -> Refusal {
        let why = why.into();
        match self.start {
            Some(start) => why.found_in(self.sent, start),
            None => why.elsewhere(),
        }
    }
}

/// The statements of one text that are still to be done, one after another.
#[derive(Debug)]
pub(super) struct Statements {
    texts: vec::IntoIter<One>,
    #[expect(dead_code, reason = "it counts for as long as it is there")]
    lease: Lease,
}

impl Statements {
    /// Those of `text`, which take their memory of `room`.
    ///
    /// # Errors
    ///
    /// When there is no room for them, or a quote does not end.
    pub(super) fn of(text: &str, room: &Room) -> Result<Self, Refusal> {
        let most = text.split(';').count();
        let bytes = most.saturating_mul(EACH).saturating_add(text.len());
        let lease = room.take(bytes);
        let lease = lease.map_err(|_| Refusal::crowded("so many statements"))?;
        let texts = leaph_sql::split(text);
        let texts = texts.map_err(|why| Refusal::from(why).found_in(text, 0))?;
        let whole = text.as_ptr().addr();
        let (mut counted, mut before) = (0, 0_usize);
        let texts = texts.into_iter().map(|one| {
            let start = one.as_ptr().addr().saturating_sub(whole);
            let since = text.get(counted..start).unwrap_or_default();
            before = before.saturating_add(since.chars().count());
            counted = start;
            One {
                text: one.to_owned(),
                start,
                before,
            }
        });
        let texts = texts.collect::<Vec<_>>().into_iter();
        Ok(Self { texts, lease })
    }
}

impl Iterator for Statements {
    type Item = One;

    fn next(&mut self) -> Option<One> {
        self.texts.next()
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        self.texts.size_hint()
    }
}

impl ExactSizeIterator for Statements {}

#[cfg(test)]
mod tests {
    use oleaph_gql::Answer;
    use oleaph_query::{Room, Value};

    use super::{EACH, Statements, of_answer};
    use crate::refusal::State;

    #[test]
    fn statements_are_split_where_there_is_room_for_them() {
        let text = format!("SELECT 'é'; SELECT 2{}", ";".repeat(10_000));
        let split = Statements::of(&text, &Room::default()).unwrap();
        let split = split.map(|one| (one.text, one.start, one.before));
        let split = split.collect::<Vec<_>>();
        let (first, second) = ("SELECT 'é';".to_owned(), "SELECT 2;".to_owned());
        assert_eq!(split, [(first, 0, 0), (second, 13, 12)]);

        let room = Room::for_most(5_000 * EACH);
        let refused = Statements::of(&text, &room).unwrap_err();
        assert_eq!(refused.state(), State::OutOfMemory);
        assert_eq!(room.taken(), 0);
    }

    #[test]
    fn an_answer_weighs_what_its_rows_do() {
        let row = vec![Value::Text("four".to_owned()), Value::Null];
        let answer = Answer::new(Vec::new(), vec![row; 3]);
        let each = 4 + 2 * size_of::<Value>() + size_of::<Vec<Value>>();
        assert_eq!(of_answer(&answer), 3 * each);
    }
}
