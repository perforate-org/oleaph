//! Asking a space a query.

mod access;
mod edits;
mod explaining;
mod hand;
mod known;
mod labels;
mod near;
mod paging;
mod sight;
mod transaction;

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::slice;
use std::sync::Arc;
use std::time::Duration;

use futures_util::future::{BoxFuture, OptionFuture, join4};
use oleaph_client::Error::{self, Contended};
use oleaph_client::{Moment, Shards, Tries, Unmade};
use oleaph_crypto::Principal;
use oleaph_gql::{
    Answer, Catalog, Changes, Defining, Explained, Fault, IndexChange, Lent, Notice, Occasion,
    Pace, Parsed, Permission, Permitting, Query, Remark, Room, Sequence, Shape, Statement,
    SubGraph, Tallied, Text, USER, Unfit, Value, Verb, apart, numbered,
};
use oleaph_logs::RequestId;
use oleaph_shard::SpaceId;
use oleaph_storage::{Deadline, Delivery};

pub use self::access::Voice;
pub(crate) use self::access::{Access, Audience};
pub(crate) use self::edits::{Editor, Fitted, unlearned};
use self::explaining::explain;
pub(crate) use self::hand::Hand;
pub(crate) use self::known::Counted;
pub use self::known::{Known, Locking};
pub use self::labels::{Glimpse, Labels};
use self::near::Noting;
pub use self::paging::Paging;
use self::sight::{Sight, Tables, When};
pub use self::transaction::{Saved, Transaction};
use crate::asker::{Asker, Asking};
use crate::grants::{self, Ungranted};
use crate::indexing::Indexing;
use crate::sent::{self, Ran, Report, Task};
use crate::site::{Clearing, Own, Within};
use crate::stop::Stop;
use crate::tabling::Tabling;
use crate::unanswered::{Broken, Denial, Unanswered};

/// How often a query is begun, at a new moment each time, when a shard no
/// longer knows the last one or something changed that the query went by.
const TRIES: usize = 5;

/// The queries of the spaces on some shards.
#[derive(Debug)]
pub struct Queries<'shards, S> {
    access: Access<'shards, S>,
}

impl<'shards, S: Shards> Queries<'shards, S> {
    /// Those of the spaces on `shards`.
    #[must_use]
    pub fn new(shards: &'shards S) -> Self {
        Self::knowing(shards, Arc::new(Known::nothing()))
    }

    /// Those of the spaces on `shards`, some of whose catalogs are
    /// `known` from earlier ones.
    #[must_use]
    pub fn knowing(shards: &'shards S, known: Arc<Known>) -> Self {
        Self {
            access: Access::new(shards, known),
        }
    }

    /// They, each of which takes its memory of what `room` does, and so does each
    /// transaction. Without, each may take as much as [one may](Room::default).
    #[must_use]
    pub fn in_room(self, room: Room) -> Self {
        Self {
            access: self.access.in_room(room),
        }
    }

    /// They, for `process`, which sees to it that others are told of the
    /// [notices](Answer::notices) of an answer, unless the
    /// [committee](Voice::Committee) of the space does. Without, a query that
    /// has any is refused, for they would come to nobody.
    #[must_use]
    pub fn heeded(self, process: u32) -> Self {
        Self {
            access: self.access.heeded(process),
        }
    }

    /// Who tells those who listen to `space` what its queries have them told, if
    /// whoever asks may have others told of something and hear what others tell.
    ///
    /// # Errors
    ///
    /// Nobody [sees to it](Self::heeded). Or whoever asks does only what they
    /// were [granted](Self::by), and no grant is of notices.
    pub async fn voice(&self, space: SpaceId) -> Result<Voice, Unanswered> {
        self.access.voice(space).await
    }

    /// Has the committee of `space`, if [that does](Voice), tell `notices`, which
    /// are part of no transaction.
    ///
    /// # Errors
    ///
    /// [`Unanswered`], when they are too many, or the committee does not answer.
    pub async fn tell(&self, space: SpaceId, notices: Vec<Notice>) -> Result<(), Unanswered> {
        let basis = self.access.basis(space);
        let told = self.access.have_told(&basis, notices);
        told.map_err(Broken::Unread)?;
        let none = Changes::default();
        let made = apart(|| basis.insist(&none, Tries::default())).await;
        Ok(made?)
    }

    /// The same, asked by `caller`, who signed that they ask, or `None`, who did
    /// not: what they were not granted to see is not there, as they are told,
    /// and they change what they were granted to. Where nobody ever granted
    /// anything, they see all of it and change nothing. Tables, indexes and
    /// grants are not for them to change.
    ///
    /// They see and change by what was granted at the moment that they read the
    /// graph of (`specs/grants`), whatever changes meanwhile.
    ///
    /// Only crash fault tolerant spaces are changed so: the committee of
    /// another cannot tell what a node let someone do from what it did itself.
    #[must_use]
    pub fn by(&self, caller: Option<Principal>) -> Self {
        self.of(Asking::new(Asker::Caller(caller)))
    }

    /// As [`Self::by`], but where nobody ever granted anything, `caller` sees
    /// nothing: a space is not open to them because nobody said who sees it.
    #[must_use]
    pub fn granted(&self, caller: Principal) -> Self {
        self.of(Asking::new(Asker::Granted(caller)))
    }

    /// As [`Self::by`], asked by `caller` with a request that they signed: what
    /// it changes it changes once, however often it comes, as `delivery` says,
    /// which no other request goes by. Each time it is answered the same.
    #[must_use]
    pub fn signed(&self, caller: Principal, delivery: Delivery) -> Self {
        self.of(Asking::new(Asker::Signed(caller, delivery)))
    }

    /// The same, asked by the request with the number `request`, if it has one:
    /// what is logged of them is found by it.
    #[must_use]
    pub fn numbered(self, request: Option<RequestId>) -> Self {
        Self {
            access: self.access.numbered(request),
        }
    }

    /// The same, asked of the part of the graph that is in `sub_graph` alone,
    /// unless that is all of it: the rest is not there, and nothing of it is
    /// changed. Tables, indexes and grants are of no part.
    #[must_use]
    pub fn within(&self, sub_graph: Option<&SubGraph>) -> Self {
        Self {
            access: self.access.within(sub_graph),
        }
    }

    fn of(&self, asking: Asking) -> Self {
        Self {
            access: self.access.of(asking),
        }
    }

    /// The answer of `space` to the GQL query `text`, whose parameters
    /// `$name` are the values of `parameters`. It sees the space as of
    /// one moment, whichever shards hold it and wherever they move
    /// meanwhile.
    ///
    /// One that changes the graph makes all its changes at one moment, as if
    /// it ran then, or none. Names that it writes and the space does not
    /// have yet are given numbers first, for good.
    ///
    /// One that grants or revokes answers nothing, once it is done: whoever
    /// asks as [themselves](Self::by) from then on sees and changes by it.
    ///
    /// One that makes or drops indexes or tables answers nothing, once they are whole
    /// or gone. Everyone reads and writes meanwhile, and whoever asks again
    /// goes on with what was left half done.
    ///
    /// One that explains what someone else sees answers with why they see it or
    /// not, as of one moment.
    ///
    /// # Errors
    ///
    /// [`Unanswered`]. Nothing is read of a query that is invalid or
    /// refused but the names in it. After
    /// [`Error::Uncertain`](oleaph_client::Error::Uncertain) its changes
    /// may have been made, and after [`Unanswered::Unheard`] they were.
    pub async fn gql(
        &self,
        space: SpaceId,
        text: &str,
        parameters: &BTreeMap<String, Value>,
    ) -> Result<Answer, Unanswered> {
        self.ask(space, Text::gql(text), parameters).await
    }

    /// The answer of `space` to the statement `text` in SQL, whose
    /// parameter `$1` is the first of `parameters`: as [`Self::gql`], over a
    /// table for each label, whose rows are the vertices or the edges that
    /// carry it.
    ///
    /// # Errors
    ///
    /// As [`Self::gql`].
    pub async fn sql(
        &self,
        space: SpaceId,
        text: &str,
        parameters: &[Value],
    ) -> Result<Answer, Unanswered> {
        let parameters = numbered(parameters.iter().cloned());
        self.ask(space, Text::sql(text), &parameters).await
    }

    /// The answer of `space` to `statement`: as [`Self::ask`], at one
    /// moment.
    ///
    /// Only a node to remove that has too many edges to go at once, 16,384,
    /// loses some first, in transactions of their own: whoever reads it then
    /// finds the rest, and if this fails part way they stay, for another
    /// call to remove.
    ///
    /// # Errors
    ///
    /// As [`Self::gql`], and as [`Statement::answered`] when nothing was
    /// changed as a node is not there.
    pub async fn answer(
        &self,
        space: SpaceId,
        statement: &Statement,
    ) -> Result<Answer, Unanswered> {
        loop {
            let answer = self.once(space, statement).await;
            let is_crowded = answer.as_ref().is_err_and(Unanswered::is_crowded);
            let Some(thinning) = statement.thinning().filter(|_| is_crowded) else {
                return answer;
            };
            match self.once(space, &thinning).await {
                // Its other edges are not for whoever asks to remove.
                Ok(thinned) if thinned.is_none() => return self.once(space, statement).await,
                // How many went is all that was lost.
                Ok(_) | Err(Unanswered::Unheard) => {}
                Err(error) => return Err(error),
            }
        }
    }

    /// The answer of `space` to `statement`, at one moment or not at all.
    async fn once(&self, space: SpaceId, statement: &Statement) -> Result<Answer, Unanswered> {
        let ask =
            async |within, text, parameters| self.within(within).ask(space, text, parameters).await;
        statement.answered(ask).await
    }

    /// A transaction of `space` as it is now.
    #[must_use]
    pub fn begin(&self, space: SpaceId) -> Transaction<'shards, S> {
        Transaction::new(self.access(), space)
    }

    /// The answer of `space` to `text`, in the language that it is in:
    /// as [`Self::gql`], also of [`numbered`] parameters.
    ///
    /// # Errors
    ///
    /// As [`Self::gql`].
    pub fn ask(
        &self,
        space: SpaceId,
        text: Text,
        parameters: &BTreeMap<String, Value>,
    ) -> impl Future<Output = Result<Answer, Unanswered>> {
        self.ask_until(space, text, parameters, Stop::never())
    }

    /// The same, until `stop` has it stop. What declares a table or an index goes on.
    ///
    /// # Errors
    ///
    /// As [`Self::ask`], and with [`Unanswered::Stopped`] when it stopped: nothing
    /// is changed then.
    pub async fn ask_until(
        &self,
        space: SpaceId,
        text: Text,
        parameters: &BTreeMap<String, Value>,
        stop: Stop<'_>,
    ) -> Result<Answer, Unanswered> {
        // Not around a future of its own: one more within the others is more
        // than the compiler looks into for some who spawn this.
        let counted = self.access.begin(space, (&text, parameters));
        let text = text.typed_by(parameters);
        let answer = match self.access.parsed(&text) {
            Err(
                Unfit::Indexing(_) | Unfit::Defining(_) | Unfit::Granting(_) | Unfit::Explaining(_),
            ) if !self.access.may_declare() => Err(Denial::Declaring.into()),
            Err(Unfit::Indexing(changes)) => apart(|| self.index(space, changes)).await,
            Err(Unfit::Defining(defining))
                if defining.derived().is_some()
                    || defining.likened().is_some()
                    || defining.verb() == Verb::RefreshMaterializedView =>
            {
                // The transaction that it is counts it.
                counted.forget();
                return apart(|| self.fill(space, (&text, parameters), &stop)).await;
            }
            Err(Unfit::Defining(defining)) => {
                let made = apart(|| self.define(space, (&defining, parameters))).await;
                // One that was not made may have left its marks as well.
                let newer = self.access.catalog(space).await;
                match (made, newer) {
                    (Err(error), _) => Err(error),
                    (Ok(_), Err(error)) => Err(error.into()),
                    (Ok(remarks), Ok(_)) => Ok(Answer::declaring(remarks)),
                }
            }
            Err(Unfit::Granting(permitting)) => {
                let granted = apart(|| self.grant(space, &permitting)).await;
                granted.map(|()| Answer::default())
            }
            Err(Unfit::Explaining(explaining)) => {
                let explained = apart(|| explain(&self.access, space, (&explaining, parameters)));
                stop.unless(explained).await.flatten()
            }
            Err(unfit) => Err(unfit.into()),
            Ok(parsed) => {
                let parameters = &*parsed.timed(parameters, || self.access.now());
                if parsed.is_edit() {
                    let edits = [(parsed, parameters)];
                    let editor = Editor::new(&self.access);
                    let counted = slice::from_ref(&counted);
                    let edited = apart(|| editor.edit(space, &edits, counted, &stop)).await;
                    edited.map(|answers| answers.into_iter().next_back().unwrap_or_default())
                } else {
                    let when = (When::Now, &counted);
                    let seen = apart(|| self.seen(space, (&parsed, parameters), when));
                    stop.unless(seen).await.flatten()
                }
            }
        };
        counted.ended(&answer);
        answer
    }

    /// Does as `permitting` says in `space`.
    async fn grant(&self, space: SpaceId, permitting: &Permitting) -> Result<(), Unanswered> {
        let catalog = self.access.catalog(space).await?;
        let permission = Permission::of(permitting, &catalog)?;
        Ok(grants::grant(self.access.shards(), space, &permission).await?)
    }

    /// The answers of `space` to several queries, each a text and its
    /// parameters, as one transaction: they run one after another at one
    /// moment, each on what those before it changed, and all of their
    /// changes are made or none.
    ///
    /// # Errors
    ///
    /// As [`Self::gql`], for the first that has no answer.
    pub async fn all(
        &self,
        space: SpaceId,
        queries: &[(Text, &BTreeMap<String, Value>)],
    ) -> Result<Vec<Answer>, Unanswered> {
        let counted = queries.iter();
        let counted = counted.map(|(text, given)| self.access.begin(space, (text, given)));
        let counted: Vec<_> = counted.collect();
        let now = self.access.now();
        let parsed = queries.iter().map(|(text, parameters)| {
            let one = self.access.parsed(text)?;
            let given = one.timed(parameters, || now);
            Ok((one, given))
        });
        let answers = match parsed.collect::<Result<Vec<_>, Unfit>>() {
            Ok(parsed) => {
                let asked = parsed.iter().map(|(one, given)| (one.clone(), &**given));
                let asked: Vec<_> = asked.collect();
                let editor = Editor::new(&self.access);
                let stop = Stop::never();
                apart(|| editor.edit(space, &asked, &counted, &stop)).await
            }
            Err(unfit) => Err(unfit.into()),
        };
        match &answers {
            Ok(answers) => {
                for (one, answer) in counted.into_iter().zip(answers) {
                    one.answered(answer);
                }
            }
            // None of them is done, whichever has no answer.
            Err(error) => counted.into_iter().for_each(|one| one.unanswered(error)),
        }
        answers
    }

    /// Runs `queries`, which a client elsewhere sent as their bytes, once,
    /// and makes their changes: what is to be told of them, as bytes. It is
    /// for a node to run near the shards that it leads.
    ///
    /// Once it is begun, it is to come to its end: nobody waits for the
    /// shards it changes meanwhile. What only reads ends once the client is
    /// `gone`.
    pub async fn run_sent(&self, queries: &[u8], gone: impl Future<Output = ()> + Send) -> Vec<u8> {
        let ran = self.ran(queries, gone).await;
        let ran = ran.unwrap_or_else(|| Report::Declined.into());
        // What is too large to tell may be asked for.
        ran.encode()
            .unwrap_or_else(|_| Ran::from(Report::Unknown).encode().unwrap_or_default())
    }

    /// What becomes of `queries`; `None` when they cannot run here.
    async fn ran(&self, queries: &[u8], gone: impl Future<Output = ()> + Send) -> Option<Ran> {
        let (task, whose, texts) = sent::decode(queries).ok()?;
        match task {
            Task::Change(errand) => {
                let editor = Editor::new(&self.access);
                let report: BoxFuture<'_, _> = apart(|| editor.report(&errand, whose, &texts));
                report.await
            }
            Task::Read(space, moment) => self.report(gone, (space, moment), whose, &texts).await,
        }
    }

    /// The spaces, as whoever asks these may read and change them.
    pub(crate) fn access(&self) -> Access<'shards, S> {
        self.access.again()
    }

    /// `space` is about to be asked `text`, which waits for locks until then.
    pub fn locking(&self, space: SpaceId, text: &Text) -> Locking {
        Locking::new(self.access.begin(space, (text, &BTreeMap::new())))
    }

    /// Whether whoever asks may change something of `space`, if only by
    /// what was granted a moment ago.
    ///
    /// # Errors
    ///
    /// [`Ungranted`], when that cannot be read.
    pub async fn may_write(&self, space: SpaceId) -> Result<bool, Unanswered> {
        let grants = self.access.settled(space).await?;
        Ok(self.access.may_write(&grants))
    }

    /// As [`Self::ask`], but a query that would change something is refused.
    ///
    /// # Errors
    ///
    /// As [`Self::gql`], and [`Unfit::Refused`] for one that changes the graph.
    pub async fn read(
        &self,
        space: SpaceId,
        text: Text,
        parameters: &BTreeMap<String, Value>,
    ) -> Result<Answer, Unanswered> {
        let counted = self.access.begin(space, (&text, parameters));
        let answer = match self.access.parsed(&text) {
            Ok(parsed) => {
                let parameters = &*parsed.timed(parameters, || self.access.now());
                apart(|| self.seen(space, (&parsed, parameters), (When::Now, &counted))).await
            }
            Err(unfit) => Err(unfit.into()),
        };
        counted.ended(&answer);
        answer
    }

    /// As [`Self::read`], but the answer comes a page at a time, all of it as of
    /// one moment: there may be more of it than one query may hold.
    ///
    /// # Errors
    ///
    /// As [`Self::read`].
    pub async fn paged(
        &self,
        space: SpaceId,
        text: Text,
        parameters: &BTreeMap<String, Value>,
    ) -> Result<Paging<'shards, S>, Unanswered> {
        let counted = self.access.begin(space, (&text, parameters));
        match self.access.parsed(&text) {
            Ok(parsed) => Paging::new(self.access(), space, (&parsed, parameters), counted).await,
            Err(unfit) => {
                let error = unfit.into();
                counted.unanswered(&error);
                Err(error)
            }
        }
    }

    /// As [`Self::read`], of `space` as it was at `moment`: each query of
    /// one moment sees the same, whatever changes meanwhile.
    ///
    /// # Errors
    ///
    /// As [`Self::read`], and with
    /// [`Error::Unsettled`](oleaph_client::Error::Unsettled) when a shard
    /// no longer knows the moment. With
    /// [`Error::Contended`](oleaph_client::Error::Contended) when what
    /// [someone](Self::by) was granted changed since the moment: neither what
    /// they might not see then is told, nor what they may not see any more.
    pub async fn read_at(
        &self,
        (space, moment): (SpaceId, Deadline),
        text: Text,
        parameters: &BTreeMap<String, Value>,
    ) -> Result<Answer, Unanswered> {
        let counted = self.access.begin(space, (&text, parameters));
        let answer = match self.access.parsed(&text) {
            Ok(parsed) => {
                let now = || Duration::from_nanos(moment.nanos());
                let parameters = &*parsed.timed(parameters, now);
                let when = When::Then(moment);
                // Whoever spawns this looks no further into what it waits for.
                let seen: BoxFuture<'_, _> =
                    apart(|| self.seen(space, (&parsed, parameters), (when, &counted)));
                seen.await
            }
            Err(unfit) => Err(unfit.into()),
        };
        counted.ended(&answer);
        answer
    }

    /// Clears away what is left of the tables that were dropped from `space`, which
    /// nobody sees any more. Whoever drops one does that for a few rows. The rest is
    /// for whoever keeps the space, now and then, and it does not matter how
    /// many do it at once or how far each comes.
    ///
    /// # Errors
    ///
    /// [`Unanswered`], when it did not come to the end: some of it is left then.
    pub async fn clear_away(&self, space: SpaceId) -> Result<(), Unanswered> {
        let mut site = self.access.live(space);
        apart(|| site.clear_away(Clearing::All)).await
    }

    /// What `parsed`, in SQL, takes and gives, by what `space` declares
    /// now, as far as that says: a type of which it says nothing is unknown.
    ///
    /// # Errors
    ///
    /// As [`Self::gql`], for one that means nothing over the tables there
    /// are.
    pub async fn shape(&self, space: SpaceId, parsed: &Parsed) -> Result<Shape, Unanswered> {
        let counted = self.access.begin(space, (parsed.text(), &BTreeMap::new()));
        let shape = self.access.shape(space, parsed).await;
        counted.shaped(&shape);
        shape
    }

    /// How `text` with `parameters` is answered by what `space` declares now.
    /// It is not asked: nothing is read or changed for it.
    ///
    /// # Errors
    ///
    /// As [`Self::gql`], for one that means nothing over the tables there
    /// are, or declares some.
    pub async fn explain(
        &self,
        space: SpaceId,
        text: &Text,
        parameters: &BTreeMap<String, Value>,
    ) -> Result<Explained, Unanswered> {
        let parsed = self.access.parsed(text)?;
        self.access.explain(space, (&parsed, parameters)).await
    }

    /// The labels of `space` now that whoever asks may see something of.
    ///
    /// # Errors
    ///
    /// When the names of the space, or who sees what, cannot be read.
    pub async fn labels(&self, space: SpaceId) -> Result<Labels, Unanswered> {
        self.access.labels(space).await
    }

    /// The sequence that `names` name, as [`Catalog::sequence_by`], of those
    /// that whoever asks sees.
    ///
    /// # Errors
    ///
    /// As [`Self::gql`], and when there is none.
    pub async fn sequence<N: AsRef<str> + Sync>(
        &self,
        space: SpaceId,
        names: &[N],
    ) -> Result<Option<Sequence>, Unanswered> {
        self.access.sequence(space, names).await
    }

    /// The functions of `space` that `text`, which is SQL, calls and the types that it
    /// names, for one that is asked of something else, as far as whoever asks sees them.
    ///
    /// # Errors
    ///
    /// [`Unanswered`], when what there is cannot be told.
    pub async fn lent(&self, space: SpaceId, text: &Text) -> Result<Lent, Unanswered> {
        self.access.lent(space, text).await
    }

    /// Makes the table that `text` says of the rows of a query, or like others, all at
    /// one moment.
    async fn fill(
        &self,
        space: SpaceId,
        (text, parameters): (&Text, &BTreeMap<String, Value>),
        stop: &Stop<'_>,
    ) -> Result<Answer, Unanswered> {
        let mut tries = Tries::default();
        loop {
            let mut transaction = self.begin(space);
            let made = async {
                let asked = apart(|| transaction.ask(text.clone(), parameters));
                let answer = stop.unless(asked).await.flatten()?;
                transaction.tell(answer.notices().collect())?;
                transaction.commit().await.map(|()| answer)
            };
            match Box::pin(made).await {
                Err(Unanswered::Broken(Broken::Unread(Contended))) => {
                    tries
                        .again(self.access.shards(), Unmade::Outrun(Contended))
                        .await?;
                }
                made => return made,
            }
        }
    }

    /// Makes the changes that `defining` says to the tables of `space`: one
    /// step by step, while everyone reads and writes on, or all at one moment.
    async fn define(
        &self,
        space: SpaceId,
        (defining, parameters): (&Defining, &BTreeMap<String, Value>),
    ) -> Result<Vec<Remark>, Unanswered> {
        let occasion = Occasion::new(self.access.now(), parameters.get(USER));
        let mut tabling = Tabling::new(self.access.live(space), occasion.clone());
        let definition = tabling.definition(defining).await?;
        if definition.pace() == Pace::Staged {
            let remarks = apart(|| tabling.change(&definition)).await?;
            // The change is made. What is left of a table goes on being cleared away.
            let mut site = tabling.into_site();
            let _cleared = apart(|| site.clear_away(Clearing::Some)).await;
            return Ok(remarks);
        }
        let mut tries = Tries::default();
        loop {
            match apart(|| self.define_at_once(space, (defining, &occasion))).await {
                Err(Unanswered::Broken(Broken::Unread(Contended))) => {
                    tries
                        .again(self.access.shards(), Unmade::Outrun(Contended))
                        .await?;
                }
                made => return made,
            }
        }
    }

    /// Makes all changes that `defining` says to the tables of `space` at
    /// one moment, unless something else is there by now.
    async fn define_at_once(
        &self,
        space: SpaceId,
        (defining, occasion): (&Defining, &Occasion),
    ) -> Result<Vec<Remark>, Unanswered> {
        let basis = self.access.basis(space);
        let own = Own::of(&basis).await?;
        let mut tabling = Tabling::new(
            Within::begun(self.access.numbering(&basis), own, &self.access.room()),
            occasion.clone(),
        );
        let definition = tabling.definition(defining).await?;
        let remarks = apart(|| tabling.change(&definition)).await?;
        let within = tabling.into_site();
        let live = self.access.live(space);
        let commit = apart(|| within.commit((&basis, Tries::default()), live));
        commit.await.map(|()| remarks)
    }

    /// Makes `changes` to the indexes of `space`, one after another.
    async fn index(&self, space: SpaceId, changes: Vec<IndexChange>) -> Result<Answer, Unanswered> {
        let mut indexing = Indexing::new(self.access.live(space));
        let mut made = Ok(());
        for change in &changes {
            if made.is_ok() {
                made = indexing.change(change).await.map(|_| ());
            }
        }
        // One that was not made may have left its marks as well.
        let newer = self.access.catalog(space).await;
        made?;
        let _newer = newer?;
        Ok(Answer::default())
    }

    /// The answer of `space` to `parsed` with `parameters`, which changes
    /// nothing.
    ///
    /// It goes by what is known of the space, and looks meanwhile whether
    /// that still holds. When it does not, the query runs again by what does,
    /// as of a new moment unless it is of one that is given.
    async fn look(
        &self,
        space: SpaceId,
        (parsed, parameters): (&Parsed, &BTreeMap<String, Value>),
        (when, noting): (When, &impl Noting),
    ) -> Result<Answer, Unanswered> {
        let mut catalog = self.access.latest(space);
        let mut grants = self.access.last_granted(space);
        let mut is_newest = false;
        let mut tables = Tables::Heeded;
        for _ in 0..TRIES {
            let sight = self.access.sight(&grants, tables.of(&catalog));
            let audience = Audience::new(sight.names(), (self.access.asker(), &grants));
            let given = audience.given(parsed, parameters);
            // The system tells what is declared now.
            let asks_beside = !matches!(given, Ok(Cow::Borrowed(_)));
            let query = given.and_then(|given| Query::new(parsed, sight.names(), &given));
            let query = query.map(|query| query.in_room(self.access.room()));
            // One that is refused may be right by what was declared since. A
            // name that is unknown may be the field of a record or one that
            // nothing has, and then the answer stands.
            let is_whole = |fit: &Query| fit.unknown().is_empty();
            let is_known = query.as_ref().is_ok_and(is_whole) && sight.is_known(&catalog);
            let is_behind = !is_newest && (asks_beside || !is_known);
            let moment = when.moment(self.access.shards());
            let graph = || Moment::at(self.access.shards(), space, moment);
            let answer = query.as_ref().ok().map(|query| {
                let answer = self.run((space, graph()), (query, noting), &sight);
                Box::pin(answer)
            });
            let is_caller = !self.access.is_trusted();
            let granted = is_caller.then(|| self.access.granted_when(space, (when, moment)));
            let newer = is_behind.then(|| self.access.catalog(space));
            // Whoever sees all may do so whatever is granted to others, and is
            // told of that by the system alone.
            let asks = asks_beside || matches!(query, Err(Unfit::System(_)));
            let is_told = !is_caller && asks;
            let others = is_told.then(|| self.access.granted_now(space));
            let (answer, granted, newer, others) = join4(
                OptionFuture::from(answer),
                OptionFuture::from(granted),
                OptionFuture::from(newer),
                OptionFuture::from(others),
            )
            .await;
            let mut is_outdated = false;
            if let Some(others) = others.transpose()? {
                is_outdated = asks_beside && others != grants;
                grants = others;
            }
            if let Some(newer) = newer.transpose()? {
                is_newest = true;
                is_outdated |= newer != catalog;
                catalog = newer;
            }
            match granted.transpose() {
                Ok(Some(granted)) => {
                    is_outdated |= granted != grants;
                    grants = granted;
                }
                Ok(None) => {}
                Err(Ungranted::Client(Error::Unsettled(_))) if when == When::Now => {
                    is_outdated = true;
                }
                Err(error) => return Err(error.into()),
            }
            // Nothing is told, not even why there is no answer, before it is
            // sure who sees what.
            if is_outdated {
                continue;
            }
            if let Err(Unfit::System(query)) = &query {
                let told = self.access.told((&grants, catalog), query, parameters);
                return told.await;
            }
            let Some(answer) = answer else {
                return match query {
                    Err(unfit) => Err(unfit.into()),
                    Ok(_) => break,
                };
            };
            let newest = self.newest(space, answer.as_ref().err()).await?;
            // What a statement in SQL means is for the tables to say, and it
            // met something of newer ones.
            let holds = |by_older: &Query| {
                let seen_now = self.access.sight(&grants, Arc::clone(&newest));
                by_older.holds_by(seen_now.names())
            };
            let is_other = if answer.as_ref().is_err_and(is_unlaid) {
                // No partition is marked by what became of a sequence.
                newest != catalog
            } else {
                newest.mark() > catalog.mark()
                    && (parsed.text().is_sql() || !query.as_ref().is_ok_and(holds))
            };
            if is_other {
                catalog = newest;
                continue;
            }
            match answer.transpose() {
                Some(answer) if when != When::Now || !answer.as_ref().is_err_and(is_unsettled) => {
                    return answer;
                }
                Some(_) => {}
                None => tables = Tables::Unheeded,
            }
        }
        Err(Broken::Unread(Contended).into())
    }

    /// The newest catalog of `space` that is known once a query failed
    /// with `error`, if it did: that says whether it is to be looked at.
    async fn newest(
        &self,
        space: SpaceId,
        error: Option<&Unanswered>,
    ) -> Result<Arc<Catalog>, Unanswered> {
        if error.is_some_and(is_unlaid) {
            Ok(self.access.catalog(space).await?)
        } else {
            Ok(self.access.latest(space))
        }
    }

    /// The answer of `graph`, that of `space`, to `query`, for whoever has
    /// `sight` of it. What it read is told to `noting`.
    async fn run(
        &self,
        (space, graph): (SpaceId, Moment<'_, S>),
        (query, noting): (&Query, &impl Noting),
        sight: &Sight<'_>,
    ) -> Result<Option<Answer>, Unanswered> {
        let graph = Tallied::new(&graph);
        let answer = self.access.run((space, &graph), query, sight).await;
        noting.note(graph.rows(), query);
        answer
    }
}

/// Whether a shard no longer knew the moment that a query was of.
const fn is_unsettled(error: &Unanswered) -> bool {
    matches!(
        error,
        Unanswered::Broken(Broken::Unread(Error::Unsettled(_)))
    )
}

/// Whether `error` says that a catalog is too old to tell what some edges
/// or vertices have.
const fn is_unlaid(error: &Unanswered) -> bool {
    matches!(error, Unanswered::Broken(Broken::Fault(Fault::Unlaid)))
}
