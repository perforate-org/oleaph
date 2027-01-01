//! What earlier queries learned of the spaces.

use std::collections::{BTreeMap, BTreeSet};
use std::net::IpAddr;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use oleaph_client::{Basis, Shards};
use oleaph_gql::{Answer, Catalog, Name, Shape, Text, Value};
use oleaph_grants::Grants;
use oleaph_logs::RequestId;
use oleaph_shard::SpaceId;
use oleaph_statements::{Asked, Ended, Language, Statements};
use oleaph_storage::Deadline;

use crate::numbers::{Numbering, Numbers};
use crate::sent::Counting;
use crate::{State, Unanswered};

/// How many statements are known to have been looked at, at most.
const MOST_SHAPED: usize = 4096;

/// For how long a query is not sent to a node once none answered it in time.
const LENGTHY: Duration = Duration::from_secs(60);

/// The catalogs that queries have read, and who sees what of the graphs, for
/// the next ones.
///
/// A name never changes its number, so one that is known is right for good,
/// and a query reads a catalog again only for a name that is not in it. Who
/// sees what may change at any time, so nobody is answered by what is known
/// of that before it was looked at again.
#[derive(Debug)]
pub struct Known {
    catalogs: Latest<Catalog>,
    grants: Latest<Grants>,
    /// The statements whose types the newest catalog was read for.
    shaped: Mutex<BTreeSet<(SpaceId, String)>>,
    /// The queries that took longer than a node runs them for another, and
    /// until when they are not sent to one again.
    lengthy: Mutex<BTreeMap<(SpaceId, String), Deadline>>,
    /// The numbers for new rows that were taken already.
    numbers: Numbers,
    /// Where what is asked is counted, if anywhere.
    statements: Option<Arc<Statements>>,
}

impl Known {
    /// Nothing is known yet.
    #[must_use]
    pub const fn nothing() -> Self {
        Self {
            catalogs: Latest::nothing(),
            grants: Latest::nothing(),
            shaped: Mutex::new(BTreeSet::new()),
            lengthy: Mutex::new(BTreeMap::new()),
            numbers: Numbers::none(),
            statements: None,
        }
    }

    /// Nothing is known yet, and all that is asked is counted in `statements`.
    #[must_use]
    pub fn counting(statements: Arc<Statements>) -> Self {
        Self {
            statements: Some(statements),
            ..Self::nothing()
        }
    }

    /// Where what is asked here is counted.
    pub(crate) const fn counting_at(&self) -> Counting {
        if self.statements.is_some() {
            Counting::Asked
        } else {
            Counting::Run
        }
    }

    /// `space` is asked `text` with the values of `parameters`, from now on.
    pub(crate) fn begin(
        &self,
        space: SpaceId,
        (text, parameters): (&Text, &BTreeMap<String, Value>),
    ) -> Counted {
        let language = if text.is_sql() {
            Language::Sql
        } else {
            Language::Gql
        };
        let asked = |statements: &Arc<Statements>| {
            let given = parameters.iter();
            let asked = statements.begin(space.get().into(), (language, text.as_str()));
            asked.with(given.map(|(name, value)| format!("${name} = {value}")))
        };
        Counted(self.statements.as_ref().map(asked))
    }

    /// A client at `from` was not let in to `space`. It was told `state`, and
    /// `why` says more to those who look after the space.
    pub fn turned_away(&self, space: SpaceId, from: IpAddr, (state, why): (State, &'static str)) {
        if let Some(statements) = &self.statements {
            let why = format!("{}: {why}", state.told());
            statements.turned_away(space.get().into(), from, why);
        }
    }

    /// The graph of `basis`, on `shards`, which gives new rows their numbers.
    pub(crate) const fn numbering<'a, 'shards, S: Shards>(
        &'a self,
        shards: &'shards S,
        basis: &'a Basis<'shards, S>,
    ) -> Numbering<'a, 'shards, S> {
        Numbering::new(shards, basis, &self.numbers)
    }

    /// Whether whoever knows this set a sequence of `space` so shortly before `now`
    /// that others may give numbers from before.
    pub(crate) fn is_apart(&self, space: SpaceId, now: Deadline) -> bool {
        self.numbers.is_apart(space, now)
    }

    /// The names known of `space`, which are none at first.
    pub(crate) fn get(&self, space: SpaceId) -> Arc<Catalog> {
        self.catalogs.get(space)
    }

    /// `catalog` is the newest of `space`.
    pub(crate) fn keep(&self, space: SpaceId, catalog: &Arc<Catalog>) {
        self.catalogs.keep(space, catalog);
    }

    /// Who saw what of `space` when that was read last.
    pub(crate) fn granted(&self, space: SpaceId) -> Arc<Grants> {
        self.grants.get(space)
    }

    /// `grants` say who sees what of `space`.
    pub(crate) fn grant(&self, space: SpaceId, grants: &Arc<Grants>) {
        self.grants.keep(space, grants);
    }

    /// Whether the newest catalog of `space` was read for the types of
    /// `text` once.
    pub(crate) fn is_shaped(&self, space: SpaceId, text: &Text) -> bool {
        held(&self.shaped).contains(&(space, text.as_str().to_owned()))
    }

    /// It was read for them.
    pub(crate) fn shaped(&self, space: SpaceId, text: &Text) {
        let mut shaped = held(&self.shaped);
        if shaped.len() >= MOST_SHAPED {
            shaped.clear();
        }
        let _is_new = shaped.insert((space, text.as_str().to_owned()));
    }

    /// Whether `text` took so long shortly before `now` that no node is to run it
    /// for this one.
    pub(super) fn is_lengthy(&self, space: SpaceId, text: &Text, now: Deadline) -> bool {
        let lengthy = held(&self.lengthy);
        // Most often there is none, and then nothing is copied to look.
        !lengthy.is_empty()
            && lengthy
                .get(&(space, text.as_str().to_owned()))
                .is_some_and(|until| now < *until)
    }

    /// It just did, at `now`.
    pub(super) fn lasted(&self, space: SpaceId, text: &Text, now: Deadline) {
        let mut lengthy = held(&self.lengthy);
        lengthy.retain(|_, until| now < *until);
        if lengthy.len() < MOST_SHAPED {
            let until = now.after(LENGTHY);
            let _before = lengthy.insert((space, text.as_str().to_owned()), until);
        }
    }
}

/// A statement that waits for locks before it is asked, as [`Queries::locking`]
/// says. One that is dropped was given up.
///
/// [`Queries::locking`]: crate::Queries::locking
#[must_use = "it is counted as one that was given up unless it is over"]
#[derive(Debug)]
pub struct Locking(Counted);

impl Locking {
    pub(crate) const fn new(counted: Counted) -> Self {
        Self(counted)
    }

    /// It holds them all, and is asked now.
    pub fn done(self) {
        self.0.locked();
    }

    /// It does not get one, as `state` says, and is not asked.
    pub fn failed(self, state: State) {
        if let Some(asked) = self.0.0 {
            asked.end(Ended::Failed(state.told().into()));
        }
    }
}

/// A query that is counted as it ends, if any is.
#[must_use = "it is counted as it ends"]
#[derive(Debug, Default)]
pub(crate) struct Counted(Option<Asked>);

impl Counted {
    /// The same, asked by the request with the number `request`.
    pub(crate) fn of(self, request: Option<RequestId>) -> Self {
        Self(self.0.map(|asked| asked.of(request)))
    }

    /// It is about to run again, as others were changing what it was to
    /// change.
    pub(crate) fn again(&self) {
        if let Some(asked) = &self.0 {
            asked.again();
        }
    }

    /// It read so many `rows`, by the indexes that `names` gives. They are
    /// asked for only when somebody is to be told of them.
    pub(crate) fn read<'n>(&self, rows: u64, names: impl FnOnce() -> BTreeSet<&'n Name>) {
        if let Some(asked) = self.0.as_ref().filter(|asked| asked.is_noted()) {
            asked.read(rows, names().into_iter().map(Name::as_str));
        }
    }

    /// It was answered with `answer`.
    pub(crate) fn answered(self, answer: &Answer) {
        if let Some(asked) = self.0 {
            asked.end(answered(answer.count()));
        }
    }

    /// It was answered with so many `rows` in all.
    pub(crate) fn finished(self, rows: usize) {
        if let Some(asked) = self.0 {
            asked.end(answered(rows));
        }
    }

    /// It has no answer, and `error` says why.
    pub(crate) fn unanswered(self, error: &Unanswered) {
        if let Some(asked) = self.0 {
            let state = State::from(error);
            asked.end(if state == State::Syntax {
                Ended::Refused
            } else {
                Ended::Failed(state.told().into())
            });
        }
    }

    /// It came to `answer`. One that is dropped was given up.
    pub(crate) fn ended(self, answer: &Result<Answer, Unanswered>) {
        match answer {
            Ok(answer) => self.answered(answer),
            Err(error) => self.unanswered(error),
        }
    }

    /// It has `shape`, by which it is asked later, or is not to be asked.
    pub(crate) fn shaped(self, shape: &Result<Shape, Unanswered>) {
        match shape {
            Ok(_) => self.forget(),
            Err(error) => self.unanswered(error),
        }
    }

    /// It has the locks that it needs, and only runs from here on.
    fn locked(self) {
        if let Some(asked) = self.0 {
            asked.locked();
        }
    }

    /// It did not run here in the end.
    pub(crate) fn forget(self) {
        if let Some(asked) = self.0 {
            asked.forget();
        }
    }
}

/// The end of a query that was answered with so many `rows`.
fn answered(rows: usize) -> Ended {
    Ended::Answered(u64::try_from(rows).unwrap_or(u64::MAX))
}

/// The last `T` that was read of each space.
#[derive(Debug)]
struct Latest<T>(Mutex<BTreeMap<SpaceId, Arc<T>>>);

impl<T> Latest<T> {
    const fn nothing() -> Self {
        Self(Mutex::new(BTreeMap::new()))
    }

    /// `read` is the newest of `space`.
    fn keep(&self, space: SpaceId, read: &Arc<T>) {
        let _older = held(&self.0).insert(space, Arc::clone(read));
    }
}

impl<T: Default> Latest<T> {
    /// That of `space`, which is the default at first.
    fn get(&self, space: SpaceId) -> Arc<T> {
        let known = held(&self.0);
        known.get(&space).map(Arc::clone).unwrap_or_default()
    }
}

/// What `mutex` holds. Nothing in it is ever half done.
fn held<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Duration;

    use oleaph_gql::{Catalog, Granting, Named, Permit, Right, Selected, Text, Whom};
    use oleaph_grants::Grants;
    use oleaph_shard::SpaceId;
    use oleaph_storage::Deadline;

    use super::{Known, LENGTHY, MOST_SHAPED, held};

    #[test]
    fn a_catalog_is_known_once_it_was_read() {
        let known = Known::nothing();
        assert_eq!(*known.get(SpaceId::DEFAULT), Catalog::default());
        let label = Named::NodeLabel("Person".parse().unwrap());
        let read = Arc::new(Catalog::default().learn(&[label]).unwrap());
        known.keep(SpaceId::DEFAULT, &read);
        assert_eq!(known.get(SpaceId::DEFAULT), read);
    }

    #[test]
    fn who_sees_what_is_known_once_it_was_read() {
        let known = Known::nothing();
        assert_eq!(*known.granted(SpaceId::DEFAULT), Grants::default());
        let grant = Granting::Grant {
            to: Whom::Everyone,
            permits: vec![Permit::new(Selected::AllNodes, Right::See)],
        };
        let read = Arc::new(Grants::default().after(&grant).unwrap());
        known.grant(SpaceId::DEFAULT, &read);
        assert_eq!(known.granted(SpaceId::DEFAULT), read);
        assert_eq!(*known.granted(SpaceId::new(7)), Grants::default());
    }

    #[test]
    fn a_query_that_took_long_is_known_for_a_while() {
        let known = Known::nothing();
        let here = SpaceId::DEFAULT;
        let [one, other, more] = [1, 2, 3].map(|number| Text::sql(format!("SELECT {number}")));
        let at = Deadline::from_millis(1);
        known.lasted(here, &one, at);
        assert!(known.is_lengthy(here, &one, at));
        assert!(!known.is_lengthy(here, &other, at));
        assert!(!known.is_lengthy(SpaceId::new(7), &one, at));
        let (soon, over) = (at.after(Duration::from_secs(1)), at.after(LENGTHY));
        known.lasted(here, &other, soon);
        assert!(
            known.is_lengthy(here, &one, soon),
            "another changes nothing"
        );
        assert!(!known.is_lengthy(here, &one, over));
        known.lasted(here, &more, over);
        assert_eq!(held(&known.lengthy).len(), 2, "the first is over");
    }

    #[test]
    fn so_many_queries_are_known_to_take_long() {
        let known = Known::nothing();
        let (here, at) = (SpaceId::DEFAULT, Deadline::from_millis(1));
        let many = (0..MOST_SHAPED).map(|number| ((here, number.to_string()), at.after(LENGTHY)));
        held(&known.lengthy).extend(many);
        let one = Text::sql("SELECT 1");
        known.lasted(here, &one, at);
        assert!(!known.is_lengthy(here, &one, at), "no room is left");
    }

    #[test]
    fn a_statement_is_looked_at_once_for_each_space() {
        let known = Known::nothing();
        let here = SpaceId::DEFAULT;
        let [one, other] = ["SELECT 1", "SELECT 2"].map(|text| Text::sql(text.to_owned()));
        known.shaped(here, &one);
        assert!(known.is_shaped(here, &one));
        assert!(!known.is_shaped(here, &other));
        assert!(!known.is_shaped(SpaceId::new(7), &one));
        // It forgets them all rather than keep ever more.
        for number in 1..MOST_SHAPED {
            known.shaped(here, &Text::sql(format!("SELECT {number}, 0")));
        }
        assert!(known.is_shaped(here, &one));
        known.shaped(here, &other);
        assert!(known.is_shaped(here, &other) && !known.is_shaped(here, &one));
    }
}
