//! Several queries, asked one by one, that come to pass at one moment.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use oleaph_client::Error::Contended;
use oleaph_client::{Across, Basis, Shards, Tries};
use oleaph_gql::{
    Answer, Answered, Catalog, Changes, Defining, Definition, Derived, Draft, Edit, Explained,
    Graph, IndexChange, Lending, Lent, Likened, Mark, Name, Notice, Occasion, Parsed, Permission,
    Permitting, Refused, Sequence, Shape, Text, Timed, Timing, USER, Undeclared, Unfit, Unplaced,
    Value, Verb, Written, lending,
};
use oleaph_grants::Grants;
use oleaph_shard::SpaceId;

use super::{Access, Audience, Counted, Editor, Fitted, Hand, unlearned};
use crate::catalogs;
use crate::indexing::Indexing;
use crate::numbers::Counts;
use crate::site::{Own, Within};
use crate::tabling::Tabling;
use crate::unanswered::{Broken, Denial, Unanswered};

/// A transaction of a space that is not over: each query sees what those
/// before it changed, nobody else does, and all of the changes are made in
/// the end or none.
///
/// It holds nothing that others wait for. What it read is looked at again
/// when it is over, and unless it all stands, as if every query had run just
/// then, nothing is changed: whoever asked begins it anew.
#[derive(Debug)]
pub struct Transaction<'shards, S> {
    access: Access<'shards, S>,
    basis: Basis<'shards, S>,
    tries: Tries,
    /// What time it began, which it is to all of its queries.
    now: Duration,
    /// `None` once a query had no answer.
    so_far: Option<SoFar>,
    /// How far it was at each [`Saved`] after the beginning.
    saves: Vec<Option<SoFar>>,
    /// Who may do what, once somebody asked who is told by that.
    grants: Option<Arc<Grants>>,
}

/// Where a transaction may go back to: its beginning, unless
/// [`Transaction::save`] gave it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Saved(usize);

/// How far a transaction got.
#[derive(Debug, Clone)]
enum SoFar {
    /// Nothing was asked, but it may be said when all references are heeded.
    Begun(Option<Timed>),
    /// This was.
    Asked(Box<Edits>),
}

/// What the queries of a transaction read and would change.
#[derive(Debug, Clone)]
struct Edits {
    written: Written,
    names: Names,
}

/// The names that the queries of a transaction go by.
#[derive(Debug, Clone)]
enum Names {
    /// Those of the space, as it changes no tables or indexes.
    Shared(Hand),
    /// Its own from the first change of them on.
    /// They number the rows of the tables that came with them.
    Own(Own, Counts),
}

/// What changes tables and indexes, and who may do what.
enum Change<'a> {
    Indexes(&'a [IndexChange]),
    Tables(&'a Defining, Occasion),
    Grants(&'a Permitting),
}

impl<'shards, S: Shards> Transaction<'shards, S> {
    /// One of `space` as it is now, for whoever has `access`.
    pub(crate) fn new(access: Access<'shards, S>, space: SpaceId) -> Self {
        Self {
            basis: access.basis(space),
            now: access.now(),
            access,
            tries: Tries::default(),
            so_far: Some(SoFar::Begun(None)),
            saves: Vec::new(),
            grants: None,
        }
    }

    /// It is `now`, since the Unix epoch, for whatever is asked of it after this.
    pub const fn stand_at(&mut self, now: Duration) {
        self.now = now;
    }

    /// Who may do what to its end, if that is anything to whoever asks.
    async fn granted(&mut self) -> Result<Arc<Grants>, Unanswered> {
        if self.access.is_trusted() {
            return Ok(Arc::default());
        }
        if let Some(grants) = &self.grants {
            return Ok(Arc::clone(grants));
        }
        let grants = self.access.granted_in(&self.basis).await??;
        self.grants = Some(Arc::clone(&grants));
        Ok(grants)
    }

    /// The answer to `text`, whose parameters `$name` are the values of
    /// `parameters`. A vertex that is new has the id that it will have.
    ///
    /// Once one has none, neither has any other before [`Self::back`].
    ///
    /// # Errors
    ///
    /// [`Unanswered`], with
    /// [`Error::Contended`](oleaph_client::Error::Contended) when the
    /// transaction is to be begun anew.
    pub async fn ask(
        &mut self,
        text: Text,
        parameters: &BTreeMap<String, Value>,
    ) -> Result<Answer, Unanswered> {
        let counted = self.access.begin(self.basis.space(), (&text, parameters));
        let answer = self.run((text, parameters), &counted).await;
        counted.ended(&answer);
        answer
    }

    async fn run(
        &mut self,
        (text, parameters): (Text, &BTreeMap<String, Value>),
        counted: &Counted,
    ) -> Result<Answer, Unanswered> {
        let so_far = self.so_far.take().ok_or(Unanswered::Undone)?;
        let parsed = match self.access.parsed(&text) {
            Err(
                Unfit::Indexing(_) | Unfit::Defining(_) | Unfit::Granting(_) | Unfit::Explaining(_),
            ) if !self.access.is_trusted() => {
                return Err(Denial::Declaring.into());
            }
            Err(Unfit::Indexing(changes)) => {
                return self.define(so_far, Change::Indexes(&changes)).await;
            }
            Err(Unfit::Defining(defining)) => {
                if let Some(derived) = defining.derived() {
                    let made = self.fill(so_far, (&defining, derived), parameters);
                    return Box::pin(made).await;
                }
                if defining.verb() == Verb::RefreshMaterializedView {
                    let made = self.refill(so_far, &defining, parameters);
                    return Box::pin(made).await;
                }
                if let Some(likened) = defining.likened() {
                    let made = self.liken(so_far, likened, parameters);
                    return Box::pin(made).await;
                }
                return self.declare(so_far, &defining, parameters).await;
            }
            Err(Unfit::Granting(permitting)) => {
                return self.define(so_far, Change::Grants(&permitting)).await;
            }
            parsed => parsed?,
        };
        let parameters = parsed.timed(parameters, || self.now);
        let so_far = match so_far.into_own() {
            Ok(before) => return self.ask_own(before, (parsed, &parameters), counted).await,
            Err(so_far) => so_far,
        };
        let asked = [(parsed, &*parameters)];
        let space = self.basis.space();
        let grants = self.granted().await?;
        let fitted = Box::pin(Editor::new(&self.access).fitted(space, &asked, &grants)).await;
        let Fitted { edits, mut hand } = match fitted {
            Err(unanswered @ Unanswered::Unfit(Unfit::System(_))) => {
                let answer = self
                    .access
                    .or_system((space, &grants), Err(unanswered), &parameters);
                let answer = answer.await?;
                // It read nothing that others may change.
                self.so_far = Some(so_far);
                return Ok(answer);
            }
            fitted => fitted?,
        };
        self.access.allow(&edits)?;
        hand.rely(&self.basis, &edits);
        let graph = self.access.numbering(&self.basis);
        let mut draft = match so_far {
            // The entries that it keeps and the tables it is held against are
            // those of its first query.
            SoFar::Asked(before) if before.names.mark() != hand.mark() => {
                return Err(anew());
            }
            SoFar::Asked(before) => Draft::resumed(&graph, before.written),
            SoFar::Begun(timed) => {
                begun(hand.draft(&graph).in_room(&self.access.room()), timed).await?
            }
        };
        let mut answer = None;
        for edit in &edits {
            let given = ((edit, &*parameters), draft);
            let editor = Editor::new(&self.access);
            let step = editor.step(space, given, &mut hand);
            let (unplaced, after) = Box::pin(step).await??;
            answer = Some(hand.knowing(unplaced, graph.aftermath()));
            draft = after;
        }
        counted.read(graph.rows(), || {
            edits.iter().flat_map(Edit::indexes).collect()
        });
        let mut written = draft.into_written();
        let answer = match answer {
            Some(unplaced) => self.placed(unplaced, &mut written).await?,
            None => Answer::default(),
        };
        self.so_far = Some(SoFar::of(written, Names::Shared(hand)));
        Ok(answer)
    }

    /// What it has `so_far`, by a catalog of its own.
    async fn owned(&self, so_far: SoFar) -> Result<(Written, Own, Counts), Unanswered> {
        let before = match so_far.into_own() {
            Ok(own) => return Ok(own),
            Err(before) => before,
        };
        let own = Own::of(&self.basis).await?;
        let written = match before {
            SoFar::Asked(before) if before.names.version() > own.latest().version() => {
                // It learned a name since it began.
                return Err(anew());
            }
            SoFar::Asked(before) => before.written,
            SoFar::Begun(timed) => {
                let graph = self.access.numbering(&self.basis);
                let draft = begun(
                    Draft::of(&graph, own.latest()).in_room(&self.access.room()),
                    timed,
                )
                .await?;
                draft.into_written()
            }
        };
        Ok((written, own, Counts::default()))
    }

    /// Makes the table that is `derived` after what it has `so_far`: the answer
    /// tells how many rows that has.
    async fn fill(
        &mut self,
        so_far: SoFar,
        (defining, derived): (&Defining, Derived<'_>),
        parameters: &BTreeMap<String, Value>,
    ) -> Result<Answer, Unanswered> {
        let (written, own, counts) = self.owned(so_far).await?;
        let shape = self.access.parsed(&derived.query())?.shape(own.latest())?;
        let steps = derived.steps(&shape, own.latest());
        let steps = steps.map_err(Unfit::from)?;
        let skipped = derived.skipped(own.latest());
        let is_made = !steps.is_empty();
        self.so_far = Some(SoFar::of(written, Names::Own(own, counts)));
        let mut answer = Answer::declaring(skipped.into_iter().collect());
        for step in steps {
            answer = Box::pin(self.ask(step, parameters)).await?;
        }
        if is_made && derived.is_view() {
            let filled = self.so_far.take().ok_or(Unanswered::Undone)?;
            let _viewed = self.declare(filled, defining, parameters).await?;
        }
        Ok(answer)
    }

    /// Has the table that `defining` says have the rows that its query has after what the
    /// transaction has `so_far`.
    async fn refill(
        &mut self,
        so_far: SoFar,
        defining: &Defining,
        parameters: &BTreeMap<String, Value>,
    ) -> Result<Answer, Unanswered> {
        let (written, own, counts) = self.owned(so_far).await?;
        let definition = Definition::of(defining, own.latest()).map_err(Unfit::from)?;
        let Some(refill) = definition.refill(own.latest()) else {
            let as_it_was = SoFar::of(written, Names::Own(own, counts));
            return self.declare(as_it_was, defining, parameters).await;
        };
        let mut open = own.clone();
        let begun = open.change(|held| refill.begun(held))?;
        self.so_far = Some(SoFar::of(written, Names::Own(open, counts)));
        let [there, now] = refill.queries(&begun);
        let there = Box::pin(self.ask(there, parameters)).await?;
        let now = Box::pin(self.ask(now, parameters)).await?;
        for (step, given) in refill.steps([there.rows(), now.rows()], &begun) {
            let _changed = Box::pin(self.ask(step, &given)).await?;
        }
        let filled = self.so_far.take().ok_or(Unanswered::Undone)?;
        let (refilled, _, counted) = self.owned(filled).await?;
        // Where it had rows before, nothing is declared otherwise, and nobody has to hear
        // of it.
        let mut own = own;
        let _done = own.change(|held| refill.done(held))?;
        self.so_far = Some(SoFar::of(refilled, Names::Own(own, counted)));
        Ok(Answer::default())
    }

    /// Declares what `defining` says after what it has `so_far`.
    async fn declare(
        &mut self,
        so_far: SoFar,
        defining: &Defining,
        parameters: &BTreeMap<String, Value>,
    ) -> Result<Answer, Unanswered> {
        let occasion = Occasion::new(self.now, parameters.get(USER));
        self.define(so_far, Change::Tables(defining, occasion))
            .await
    }

    /// Makes the table that is `likened` to others after what it has `so_far`.
    async fn liken(
        &mut self,
        so_far: SoFar,
        likened: Likened<'_>,
        parameters: &BTreeMap<String, Value>,
    ) -> Result<Answer, Unanswered> {
        let (written, own, counts) = self.owned(so_far).await?;
        let skipped = likened.skipped(own.latest());
        self.so_far = Some(SoFar::of(written, Names::Own(own, counts)));
        if let Some(skipped) = skipped {
            return Ok(Answer::declaring(vec![skipped]));
        }
        let mut columns = Vec::new();
        for query in likened.columns() {
            columns.push(self.told(query, parameters).await?);
        }
        let _made = Box::pin(self.ask(likened.declaring(&columns), parameters)).await?;
        let more = likened.more().into_iter().flat_map(|(_, more)| more);
        for query in more {
            for said in self.told(query, parameters).await? {
                let _said = Box::pin(self.ask(likened.saying(&said), parameters)).await?;
            }
        }
        Ok(Answer::default())
    }

    /// The rows of `query`, each a text.
    async fn told(
        &mut self,
        query: Text,
        parameters: &BTreeMap<String, Value>,
    ) -> Result<Vec<String>, Unanswered> {
        let answer = Box::pin(self.ask(query, parameters)).await?;
        let rows = answer.rows().iter().filter_map(|row| match &**row {
            [Value::Text(text)] => Some(text.clone()),
            _ => None,
        });
        Ok(rows.collect())
    }

    /// Makes `change` to what it has `so_far`, by a
    /// catalog of its own from here on.
    async fn define(&mut self, so_far: SoFar, change: Change<'_>) -> Result<Answer, Unanswered> {
        let held = self.owned(so_far).await?;
        if let Change::Grants(permitting) = change {
            let (written, mut own, counts) = held;
            let permission = Permission::of(permitting, own.latest())?;
            own.grants_mut().grant(&self.basis, &permission).await?;
            self.so_far = Some(SoFar::of(written, Names::Own(own, counts)));
            return Ok(Answer::default());
        }
        let site = Within::new(self.access.numbering(&self.basis), held);
        let mut remarks = Vec::new();
        let site = match change {
            Change::Grants(_) => site,
            Change::Indexes(changes) => {
                let mut indexing = Indexing::new(site);
                for one in changes {
                    let _skipped = Box::pin(indexing.change(one)).await?;
                }
                indexing.into_site()
            }
            Change::Tables(defining, occasion) => {
                let mut tabling = Tabling::new(site, occasion);
                let definition = tabling.definition(defining).await?;
                remarks = Box::pin(tabling.change(&definition)).await?;
                tabling.into_site()
            }
        };
        let (edited, declared, counts) = site.into_parts();
        self.so_far = Some(SoFar::of(edited, Names::Own(declared, counts)));
        Ok(Answer::declaring(remarks))
    }

    /// The answer to `parsed` with `parameters` after what is `written`, by the
    /// catalog that is its `own`.
    async fn ask_own(
        &mut self,
        (before, mut own, counts): (Written, Own, Counts),
        (parsed, parameters): (Parsed, &BTreeMap<String, Value>),
        counted: &Counted,
    ) -> Result<Answer, Unanswered> {
        let grants = if parsed.asks_beside(own.latest()) {
            own.grants().held(&self.basis).await?.into_owned()
        } else {
            Grants::default()
        };
        let asked = [(parsed, parameters)];
        let edits_by =
            |latest: &Catalog| Audience::new(latest, (self.access.asker(), &grants)).edits(&asked);
        let mut edits = edits_by(own.latest());
        if let Some(names) = edits.as_ref().err().and_then(unlearned) {
            let latest = own.change(|held| held.learn(names))?;
            edits = edits_by(&latest);
        }
        let edits = match edits {
            Err(Unfit::System(query)) => {
                let granted = own.grants().held(&self.basis).await?;
                let audience = Audience::new(own.latest(), (self.access.asker(), &granted));
                let answer = audience.told(&query, parameters).await?;
                self.so_far = Some(SoFar::of(before, Names::Own(own, counts)));
                return Ok(answer);
            }
            edits => edits?,
        };
        self.access.allow(&edits)?;
        let graph = own.counting(self.access.numbering(&self.basis), counts);
        let latest = own.latest();
        let failed = |broken| own.told(broken);
        let mut draft = Draft::resumed(&graph, before).by(latest);
        let mut answer = None;
        for edit in &edits {
            let mut edited = Box::pin(draft.run(edit)).await.map_err(failed)?;
            let answered = edited.answer(latest).await?;
            let (Answered::Named(unplaced) | Answered::Numbered(unplaced)) = answered;
            answer = Some(unplaced.with(graph.aftermath()));
            draft = edited.into_draft();
        }
        counted.read(graph.rows(), || {
            edits.iter().flat_map(Edit::indexes).collect()
        });
        let mut written = draft.into_written();
        let recounted = graph.into_counts();
        let answer = match answer {
            Some(unplaced) => self.placed(unplaced, &mut written).await?,
            None => Answer::default(),
        };
        self.so_far = Some(SoFar::of(written, Names::Own(own, recounted)));
        Ok(answer)
    }

    /// Has rows be held against what they name as `timing` says from here on, as
    /// far as that may wait until the end: now, where they waited and do not any
    /// more.
    ///
    /// # Errors
    ///
    /// [`Unanswered`], after which it is as after a query that had no answer.
    pub async fn heed(&mut self, timing: &Timing) -> Result<(), Unanswered> {
        let so_far = self.so_far.take().ok_or(Unanswered::Undone)?;
        let so_far = match (so_far, timing.of_all()) {
            // What it is of is known by the time that there is something to it.
            (SoFar::Begun(_), Some(timed)) => SoFar::Begun(Some(timed)),
            (SoFar::Begun(timed), None) => {
                let space = self.basis.space();
                let grants = self.granted().await?;
                let _latest = self.access.catalog(space).await?;
                let hand = self.access.hand(space, &grants);
                let graph = self.access.numbering(&self.basis);
                let written = begun(hand.draft(&graph).in_room(&self.access.room()), timed)
                    .await?
                    .into_written();
                let edits = Edits {
                    written,
                    names: Names::Shared(hand),
                };
                self.timed(edits, timing).await?
            }
            (SoFar::Asked(edits), _) => self.timed(*edits, timing).await?,
        };
        self.so_far = Some(so_far);
        Ok(())
    }

    /// The `edits`, where references wait as `timing` says.
    async fn timed(&self, edits: Edits, timing: &Timing) -> Result<SoFar, Unanswered> {
        let Edits { written, names } = edits;
        let timed = timing.among(names.told_of());
        let timed = timed.map_err(|untimed| Unfit::from(Refused::Untimed(untimed)))?;
        let graph = self.access.numbering(&self.basis);
        let mut draft = Draft::resumed(&graph, written);
        let heeded = Box::pin(draft.heed(&timed)).await;
        heeded.map_err(|broken| names.told(broken))?;
        Ok(SoFar::of(draft.into_written(), names))
    }

    /// Has another who has a value that only one may be told of now, if one is
    /// known of, and not only once the changes are to be made: whoever goes back
    /// to a [`Saved`] then may go on. It costs one more look at the shards after
    /// each query that gives such a value to something.
    ///
    /// # Errors
    ///
    /// [`Unanswered`], after which it is as after a query that had no answer.
    pub async fn claim(&mut self) -> Result<(), Unanswered> {
        let is_asked = |so_far: &mut SoFar| matches!(so_far, SoFar::Asked(_));
        let Some(SoFar::Asked(mut edits)) = self.so_far.take_if(is_asked) else {
            return Ok(());
        };
        let claimed = edits.written.claim();
        let claimed = claimed.map_err(|fault| edits.names.told(fault.into()))?;
        let held = Box::pin(self.basis.values(claimed.keys())).await;
        let held = held.map_err(Broken::Unread)?;
        let granted = edits.written.grant(&claimed, &held);
        granted.map_err(|fault| edits.names.told(fault.into()))?;
        self.so_far = Some(SoFar::Asked(edits));
        Ok(())
    }

    /// `unplaced` with the ids that the new vertices are to have, as they have
    /// in what is `written` from here on, if it tells of any.
    async fn placed(
        &self,
        unplaced: Unplaced,
        written: &mut Written,
    ) -> Result<Answer, Unanswered> {
        if !unplaced.is_awaiting() {
            return Ok(unplaced.placed(&BTreeMap::new()));
        }
        let changes = written.changes().map_err(Broken::from)?;
        let numbers = Box::pin(self.basis.number(&changes, &self.tries)).await;
        let numbers = numbers.map_err(Broken::Unread)?;
        written.number(numbers.clone());
        Ok(unplaced.placed(&numbers))
    }

    /// As [`Queries::shape`](super::Queries::shape), by what it declared itself among it.
    ///
    /// # Errors
    ///
    /// As [`Queries::shape`](super::Queries::shape).
    pub async fn shape(&self, parsed: &Parsed) -> Result<Shape, Unanswered> {
        let space = self.basis.space();
        let counted = self.access.begin(space, (parsed.text(), &BTreeMap::new()));
        let shape = if let Some(own) = self.own() {
            parsed.shape(own).map_err(Unanswered::from)
        } else {
            self.access.shape(space, parsed).await
        };
        counted.shaped(&shape);
        shape
    }

    /// As [`Queries::explain`](super::Queries::explain), by what it declared itself among it.
    ///
    /// # Errors
    ///
    /// As [`Queries::explain`](super::Queries::explain).
    pub async fn explain(
        &self,
        text: &Text,
        parameters: &BTreeMap<String, Value>,
    ) -> Result<Explained, Unanswered> {
        let parsed = self.access.parsed(text)?;
        if let Some(own) = self.own() {
            let parameters = &*parsed.timed(parameters, || self.now);
            // How it is answered is the same whatever is granted.
            let nobody = Grants::default();
            let audience = Audience::new(own, (self.access.asker(), &nobody));
            return audience.explain(&parsed, parameters);
        }
        let asked = (&parsed, parameters);
        self.access.explain(self.basis.space(), asked).await
    }

    /// As [`Queries::sequence`](super::Queries::sequence), by what it declared itself among it.
    ///
    /// # Errors
    ///
    /// As [`Queries::sequence`](super::Queries::sequence).
    pub async fn sequence<N: AsRef<str> + Sync>(
        &self,
        names: &[N],
    ) -> Result<Option<Sequence>, Unanswered> {
        if let Some(own) = self.own() {
            let found = own.sequence_by(names).map_err(Refused::NoSequence);
            return Ok(found.map_err(Unfit::from)?);
        }
        self.access.sequence(self.basis.space(), names).await
    }

    /// Makes a schema called `name`, whatever that is.
    ///
    /// # Errors
    ///
    /// [`Unanswered`], also when there is one, after which it is as after a query that had
    /// no answer.
    pub async fn house(&mut self, name: &Name) -> Result<(), Unanswered> {
        let so_far = self.so_far.take().ok_or(Unanswered::Undone)?;
        let (written, mut own, counts) = self.owned(so_far).await?;
        let _latest = own.change(|held| held.house(name))?;
        self.so_far = Some(SoFar::of(written, Names::Own(own, counts)));
        Ok(())
    }

    /// Takes up what is `lent`: later queries find it where none of their own is.
    ///
    /// # Errors
    ///
    /// As [`Self::house`].
    pub async fn borrow(&mut self, lent: &Lent) -> Result<(), Unanswered> {
        let so_far = self.so_far.take().ok_or(Unanswered::Undone)?;
        let (written, mut own, counts) = self.owned(so_far).await?;
        let _latest = own.change(|held| Ok::<_, Undeclared>(lent.taken_by(held)))?;
        self.so_far = Some(SoFar::of(written, Names::Own(own, counts)));
        Ok(())
    }

    /// As [`Queries::lent`](super::Queries::lent), by what it declared itself among it.
    ///
    /// # Errors
    ///
    /// As [`Queries::lent`](super::Queries::lent).
    pub async fn lent(&self, text: &Text) -> Result<Lent, Unanswered> {
        if let Some(own) = self.own() {
            let (Lending::Whole(lent) | Lending::Part(lent)) =
                lending(text, own).map_err(catalogs::Error::from)?;
            return Ok(lent);
        }
        self.access.lent(self.basis.space(), text).await
    }

    /// What there is by what it declared itself, if it did.
    #[must_use]
    pub fn own(&self) -> Option<&Catalog> {
        match &self.so_far {
            Some(SoFar::Asked(edits)) => match &edits.names {
                Names::Own(own, _) => Some(own.latest()),
                Names::Shared(_) => None,
            },
            Some(SoFar::Begun(_)) | None => None,
        }
    }

    /// Has its changes be made only while the space holds under `key` what
    /// it did when the transaction began, however the queries came to them.
    ///
    /// # Errors
    ///
    /// [`Unanswered`], when what it read is not known any more.
    pub fn rely(&self, key: &[u8]) -> Result<(), Unanswered> {
        self.basis.rely(key).map_err(Broken::Unread)?;
        Ok(())
    }

    /// Has the committee of the space, if [that does](super::Voice), tell
    /// `notices` once its changes are made, and nothing that it was to tell
    /// before.
    ///
    /// # Errors
    ///
    /// [`Unanswered`], when they are too many.
    pub fn tell(&self, notices: Vec<Notice>) -> Result<(), Unanswered> {
        let told = self.access.have_told(&self.basis, notices);
        Ok(told.map_err(Broken::Unread)?)
    }

    /// Where it is now, to go [back](Self::back) to.
    pub fn save(&mut self) -> Saved {
        self.saves.push(self.so_far.clone());
        Saved(self.saves.len())
    }

    /// Goes back to where it was at `saved`, as if nothing had been asked
    /// since. What was saved later is gone.
    pub fn back(&mut self, saved: Saved) {
        self.saves.truncate(saved.0);
        self.so_far = match saved.0.checked_sub(1) {
            None => Some(SoFar::Begun(None)),
            Some(place) => self.saves.get(place).cloned().flatten(),
        };
    }

    /// Forgets `saved` and what was saved later: it never goes back there.
    pub fn release(&mut self, saved: Saved) {
        self.saves.truncate(saved.0.saturating_sub(1));
    }

    /// Whether all that it and the transaction `beside` read stood at one
    /// moment. It changes nothing, whatever they were asked.
    ///
    /// # Errors
    ///
    /// [`Unanswered`], with
    /// [`Error::Contended`](oleaph_client::Error::Contended) when it did not.
    pub async fn verify_with(mut self, mut beside: Across<'shards, S>) -> Result<(), Unanswered> {
        beside.forget_writes();
        self.basis.join(beside);
        self.change_nothing().await
    }

    /// Makes all of its changes, as [`Self::commit`] does, and those of the
    /// transaction `beside`, or none, while all that both read stands.
    ///
    /// # Errors
    ///
    /// As [`Self::commit`].
    pub async fn commit_with(mut self, beside: Across<'shards, S>) -> Result<(), Unanswered> {
        self.basis.join(beside);
        self.commit().await
    }

    /// Ends it without a change of its own.
    async fn change_nothing(self) -> Result<(), Unanswered> {
        let made = Box::pin(self.basis.commit(&Changes::default(), &self.tries)).await;
        made.map(drop).map_err(Unanswered::from)
    }

    /// Makes all of its changes.
    ///
    /// # Errors
    ///
    /// [`Unanswered`], [`Unanswered::Undone`] once a query had no answer, and with
    /// [`Error::Contended`](oleaph_client::Error::Contended) when something
    /// that it read is no longer so, and none of them is made. After
    /// [`Error::Uncertain`](oleaph_client::Error::Uncertain) they may have
    /// been.
    pub async fn commit(mut self) -> Result<(), Unanswered> {
        let edits = match self.so_far.take().ok_or(Unanswered::Undone)? {
            SoFar::Asked(edits) => edits,
            SoFar::Begun(_) => return self.change_nothing().await,
        };
        let Edits { written, names } = *edits;
        let graph = self.access.numbering(&self.basis);
        let space = self.basis.space();
        match names {
            Names::Shared(hand) => {
                let mut draft = Draft::resumed(&graph, written);
                let _staying = draft.staying();
                let editor = Editor::new(&self.access);
                let concluded = editor.conclude(space, draft, &hand);
                let changes = Box::pin(concluded).await??;
                let made = Box::pin(self.basis.commit(&changes, &self.tries)).await;
                if made.is_err() {
                    // It may have gone by tables or indexes that are there no
                    // more, and the next one is not to.
                    let _newer = self.access.catalog(space).await;
                }
                let _numbers = made.map_err(|unmade| hand.told(unmade))?;
            }
            Names::Own(own, counts) => {
                let site = Within::new(graph, (written, own, counts));
                let live = self.access.live(space);
                Box::pin(site.commit((&self.basis, self.tries), live)).await?;
                let _newer = self.access.catalog(space).await;
            }
        }
        Ok(())
    }
}

impl SoFar {
    /// Where `written` is changed by `names`.
    fn of(written: Written, names: Names) -> Self {
        Self::Asked(Box::new(Edits { written, names }))
    }

    /// What was changed by a catalog of its own, if that was so.
    fn into_own(self) -> Result<(Written, Own, Counts), Self> {
        let edits = match self {
            Self::Asked(edits) => *edits,
            Self::Begun(_) => return Err(self),
        };
        match edits.names {
            Names::Own(own, counts) => Ok((edits.written, own, counts)),
            names @ Names::Shared(_) => Err(Self::of(edits.written, names)),
        }
    }
}

impl Names {
    /// The version of the catalog that has them.
    fn version(&self) -> u64 {
        match self {
            Self::Shared(hand) => hand.version(),
            Self::Own(own, _) => own.latest().version(),
        }
    }

    /// How far they are of the tables and indexes.
    fn mark(&self) -> Mark {
        match self {
            Self::Shared(hand) => hand.mark(),
            Self::Own(own, _) => own.latest().mark(),
        }
    }

    /// Those of them that whoever asks knows.
    fn told_of(&self) -> &Catalog {
        match self {
            Self::Shared(hand) => hand.names(),
            Self::Own(own, _) => own.latest(),
        }
    }

    /// Why a query by them has no answer that is `broken`.
    fn told(&self, broken: Broken) -> Unanswered {
        match self {
            Self::Shared(hand) => hand.told(broken),
            Self::Own(own, _) => own.told(broken),
        }
    }
}

/// The `draft` of one of which nothing was asked, where references wait as was
/// `timed`.
async fn begun<G: Graph<Error = oleaph_client::Error>>(
    mut draft: Draft<'_, G>,
    timed: Option<Timed>,
) -> Result<Draft<'_, G>, Unanswered> {
    if let Some(timed) = timed {
        draft.heed(&timed).await?;
    }
    Ok(draft)
}

/// Why a transaction is to be begun anew.
const fn anew() -> Unanswered {
    Unanswered::Broken(Broken::Unread(Contended))
}
