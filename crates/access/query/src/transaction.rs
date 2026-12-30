//! Several queries, asked one by one, that come to pass at one moment.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use oleaph_client::Error::Contended;
use oleaph_client::{Basis, Shards, Tries};
use oleaph_gql::{
    Answer, Answered, Catalog, Defining, Draft, Edit, Explained, Fault, IndexChange, Mark,
    Occasion, Parsed, Permission, Permitting, Refused, Sequence, Shape, Text, USER, Unfit,
    Unplaced, Value, Written,
};
use oleaph_grants::Grants;
use oleaph_shard::SpaceId;

use crate::indexing::Indexing;
use crate::numbers::Counts;
use crate::queries::{self, Access, Counted, Editor, Fitted, Hand, Queries, edits, unlearned};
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
#[derive(Debug, Clone, Default)]
struct SoFar(Option<Edits>);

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
    /// One of `space` as it is now, asked by `queries`.
    #[must_use]
    pub fn new(queries: &Queries<'shards, S>, space: SpaceId) -> Self {
        let access = queries.access();
        Self {
            basis: access.basis(space),
            now: access.now(),
            access,
            tries: Tries::default(),
            so_far: Some(SoFar::default()),
            saves: Vec::new(),
            grants: None,
        }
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
        let parsed = match Parsed::of(&text) {
            Err(
                Unfit::Indexing(_) | Unfit::Defining(_) | Unfit::Granting(_) | Unfit::Explaining(_),
            ) if !self.access.is_trusted() => {
                return Err(Denial::Declaring.into());
            }
            Err(Unfit::Indexing(changes)) => {
                return self.define(so_far, Change::Indexes(&changes)).await;
            }
            Err(Unfit::Defining(defining)) => {
                let occasion = Occasion::new(self.now, parameters.get(USER));
                let change = Change::Tables(&defining, occasion);
                return self.define(so_far, change).await;
            }
            Err(Unfit::Granting(permitting)) => {
                return self.define(so_far, Change::Grants(&permitting)).await;
            }
            parsed => parsed?,
        };
        let parameters = parsed.timed(parameters, || self.now);
        if let SoFar(Some(Edits {
            written,
            names: Names::Own(own, counts),
        })) = so_far
        {
            let before = (written, own, counts);
            return self.ask_own(before, (parsed, &parameters), counted).await;
        }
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
        self.access.allow(space, &edits)?;
        let graph = self.access.numbering(&self.basis);
        let mut draft = match so_far.0 {
            // The entries that it keeps and the tables it is held against are
            // those of its first query.
            Some(before) if before.names.mark() != hand.mark() => {
                return Err(anew());
            }
            Some(before) => Draft::resumed(&graph, before.written),
            None => hand.draft(&graph),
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

    /// Makes `change` to what it has `so_far`, by a
    /// catalog of its own from here on.
    async fn define(&mut self, so_far: SoFar, change: Change<'_>) -> Result<Answer, Unanswered> {
        let graph = self.access.numbering(&self.basis);
        let held = match so_far.0 {
            Some(Edits {
                written,
                names: Names::Own(own, counts),
            }) => (written, own, counts),
            before => {
                let own = Own::of(&self.basis).await?;
                let written = match before {
                    Some(before) if before.names.version() > own.latest().version() => {
                        // It learned a name since it began.
                        return Err(anew());
                    }
                    Some(before) => before.written,
                    None => Draft::of(&graph, own.latest()).into_written(),
                };
                (written, own, Counts::default())
            }
        };
        if let Change::Grants(permitting) = change {
            let (written, mut own, counts) = held;
            let permission = Permission::of(permitting, own.latest())?;
            own.grants_mut().grant(&self.basis, &permission).await?;
            self.so_far = Some(SoFar::of(written, Names::Own(own, counts)));
            return Ok(Answer::default());
        }
        let site = Within::new(graph, held);
        let site = match change {
            Change::Grants(_) => site,
            Change::Indexes(changes) => {
                let mut indexing = Indexing::new(site);
                for one in changes {
                    Box::pin(indexing.change(one)).await?;
                }
                indexing.into_site()
            }
            Change::Tables(defining, occasion) => {
                let mut tabling = Tabling::new(site, occasion);
                let definition = tabling.definition(defining).await?;
                Box::pin(tabling.change(&definition)).await?;
                tabling.into_site()
            }
        };
        let (edited, declared, counts) = site.into_parts();
        self.so_far = Some(SoFar::of(edited, Names::Own(declared, counts)));
        Ok(Answer::default())
    }

    /// The answer to `parsed` with `parameters` after what is `written`, by the
    /// catalog that is its `own`.
    async fn ask_own(
        &mut self,
        (before, mut own, counts): (Written, Own, Counts),
        (parsed, parameters): (Parsed, &BTreeMap<String, Value>),
        counted: &Counted,
    ) -> Result<Answer, Unanswered> {
        let asked = [(parsed, parameters)];
        let mut edits = edits(&asked, own.latest());
        if let Some(names) = edits.as_ref().err().and_then(unlearned) {
            let latest = own.change(|held| held.learn(names))?;
            edits = queries::edits(&asked, &latest);
        }
        let edits = match edits {
            Err(Unfit::System(query)) => {
                let grants = own.grants().held(&self.basis).await?;
                let by = (&*grants, Arc::clone(own.latest()));
                let answer = self.access.told(by, &query, parameters).await?;
                self.so_far = Some(SoFar::of(before, Names::Own(own, counts)));
                return Ok(answer);
            }
            edits => edits?,
        };
        self.access.allow(self.basis.space(), &edits)?;
        let graph = own.counting(self.access.numbering(&self.basis), counts);
        let latest = own.latest();
        let failed = |broken| own.told(broken);
        let mut draft = Draft::resumed(&graph, before).by(latest);
        let mut answer = None;
        for edit in &edits {
            let mut edited = Box::pin(edit.run(draft)).await.map_err(failed)?;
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

    /// Has another who has a value that only one may be told of now, if one is
    /// known of, and not only once the changes are to be made: whoever goes back
    /// to a [`Saved`] then may go on. It costs one more look at the shards after
    /// each query that gives such a value to something.
    ///
    /// # Errors
    ///
    /// [`Unanswered`], after which it is as after a query that had no answer.
    pub async fn claim(&mut self) -> Result<(), Unanswered> {
        let Some(SoFar(Some(mut edits))) = self.so_far.take_if(|so_far| so_far.0.is_some()) else {
            return Ok(());
        };
        let claimed = edits.written.claim();
        let claimed = claimed.map_err(|fault| edits.names.told(fault))?;
        let held = Box::pin(self.basis.values(claimed.keys())).await;
        let held = held.map_err(Broken::Unread)?;
        let granted = edits.written.grant(&claimed, &held);
        granted.map_err(|fault| edits.names.told(fault))?;
        self.so_far = Some(SoFar(Some(edits)));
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

    /// As [`Queries::shape`], by what it declared itself among it.
    ///
    /// # Errors
    ///
    /// As [`Queries::shape`].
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

    /// As [`Queries::explain`], by what it declared itself among it.
    ///
    /// # Errors
    ///
    /// As [`Queries::explain`].
    pub async fn explain(
        &self,
        text: &Text,
        parameters: &BTreeMap<String, Value>,
    ) -> Result<Explained, Unanswered> {
        let parsed = Parsed::of(text)?;
        if let Some(own) = self.own() {
            let parameters = &*parsed.timed(parameters, || self.now);
            return Ok(Explained::of(&parsed, own, parameters)?);
        }
        let asked = (&parsed, parameters);
        self.access.explain(self.basis.space(), asked).await
    }

    /// As [`Queries::sequence`], by what it declared itself among it.
    ///
    /// # Errors
    ///
    /// As [`Queries::sequence`].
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

    /// What there is by what it declared itself, if it did.
    fn own(&self) -> Option<&Catalog> {
        match &self.so_far {
            Some(SoFar(Some(Edits {
                names: Names::Own(own, _),
                ..
            }))) => Some(own.latest()),
            _ => None,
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
            None => Some(SoFar::default()),
            Some(place) => self.saves.get(place).cloned().flatten(),
        };
    }

    /// Forgets `saved` and what was saved later: it never goes back there.
    pub fn release(&mut self, saved: Saved) {
        self.saves.truncate(saved.0.saturating_sub(1));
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
    pub async fn commit(self) -> Result<(), Unanswered> {
        let Some(edits) = self.so_far.ok_or(Unanswered::Undone)?.0 else {
            return Ok(());
        };
        let Edits { written, names } = edits;
        let graph = self.access.numbering(&self.basis);
        let space = self.basis.space();
        match names {
            Names::Shared(hand) => {
                let draft = Draft::resumed(&graph, written);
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
    const fn of(written: Written, names: Names) -> Self {
        Self(Some(Edits { written, names }))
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

    /// Why a query by them has no answer that `fault` stopped.
    fn told(&self, fault: Fault) -> Unanswered {
        let broken = Broken::Fault(fault);
        match self {
            Self::Shared(hand) => hand.told(broken),
            Self::Own(own, _) => own.told(broken),
        }
    }
}

/// Why a transaction is to be begun anew.
const fn anew() -> Unanswered {
    Unanswered::Broken(Broken::Unread(Contended))
}
