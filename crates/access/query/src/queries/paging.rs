//! The answer to a query a page at a time, all of it as of one moment.

use std::collections::BTreeMap;
use std::mem;
use std::num::NonZeroUsize;
use std::sync::Arc;

use futures_util::future::{OptionFuture, join, try_join};
use oleaph_client::{Error, Moment, Shards};
use oleaph_gql::{
    Answer, Catalog, Outcome, Pages, Parsed, Parted, Query, Tallied, Unfit, Value, Viewed, apart,
};
use oleaph_grants::Grants;
use oleaph_shard::SpaceId;
use oleaph_storage::Deadline;

use super::TRIES;
use super::access::{Access, Audience};
use super::known::Counted;
use super::sight::{Sight, Tables, When};
use crate::catalogs;
use crate::grants::Ungranted;
use crate::unanswered::{Broken, Unanswered};

/// How many rows the first page begins with: few, for the first ones to be
/// told soon.
const FIRST: NonZeroUsize = match NonZeroUsize::new(256) {
    Some(first) => first,
    None => NonZeroUsize::MIN,
};

/// What is left of the answer to a query that only reads: it is made as it is
/// asked for, so it may be larger than one query holds.
///
/// All of it is of one moment. Once a shard no longer knows that, as others
/// changed much since, the rest cannot be told.
#[derive(Debug)]
pub struct Paging<'shards, S> {
    access: Access<'shards, S>,
    space: SpaceId,
    left: Left,
    counted: Counted,
    /// How many rows were told.
    rows: usize,
}

#[derive(Debug)]
enum Left {
    /// All of the answer, as the system told it.
    Whole(Answer),
    Asked(Box<Asked>),
    Nothing,
}

/// A query on its way.
#[derive(Debug)]
struct Asked {
    moment: Deadline,
    catalog: Arc<Catalog>,
    grants: Arc<Grants>,
    query: Query,
    pages: Pages,
}

impl<'shards, S: Shards> Paging<'shards, S> {
    /// The answer to `parsed` with `parameters`.
    pub(super) async fn new(
        access: Access<'shards, S>,
        space: SpaceId,
        (parsed, parameters): (&Parsed, &BTreeMap<String, Value>),
        counted: Counted,
    ) -> Result<Self, Unanswered> {
        let left = match apart(|| begun(&access, space, (parsed, parameters), &counted)).await {
            Ok(left) => left,
            Err(error) => {
                counted.unanswered(&error);
                return Err(error);
            }
        };
        Ok(Self {
            access,
            space,
            left,
            counted,
            rows: 0,
        })
    }

    /// The next rows of the answer, or none once it is whole. The first has the
    /// columns though it has no rows, and nobody is told of others without.
    ///
    /// # Errors
    ///
    /// As [`Queries::read_at`](super::Queries::read_at). Nothing comes after.
    pub async fn next(&mut self) -> Result<Option<Answer>, Unanswered> {
        let next = apart(|| self.more()).await;
        match &next {
            Ok(Some(answer)) => self.rows = self.rows.saturating_add(answer.count()),
            Ok(None) => mem::take(&mut self.counted).finished(self.rows),
            Err(error) => {
                self.left = Left::Nothing;
                mem::take(&mut self.counted).unanswered(error);
            }
        }
        next
    }

    async fn more(&mut self) -> Result<Option<Answer>, Unanswered> {
        let is_first = self.rows == 0;
        while let Left::Asked(asked) = &mut self.left {
            let answer = asked.next(&self.access, self.space, &self.counted).await?;
            let is_done = asked.pages.is_done();
            if is_done {
                self.left = Left::Nothing;
            }
            if !answer.rows().is_empty() || (is_done && is_first) {
                return Ok(Some(answer));
            }
        }
        Ok(match mem::replace(&mut self.left, Left::Nothing) {
            Left::Whole(answer) => Some(answer),
            Left::Asked(_) | Left::Nothing => None,
        })
    }
}

impl<S> Outcome for Paging<'_, S> {
    fn is_nothing(&self) -> bool {
        // Whether any rows come is not known yet.
        false
    }
}

/// What is to come of the answer to `parsed` with `parameters`.
async fn begun<S: Shards>(
    access: &Access<'_, S>,
    space: SpaceId,
    (parsed, parameters): (&Parsed, &BTreeMap<String, Value>),
    counted: &Counted,
) -> Result<Left, Unanswered> {
    let parameters = &*parsed.timed(parameters, || access.now());
    let mut unsettled = None;
    for _ in 0..TRIES {
        let moment = access.shards().now();
        // What is there at the moment had its name before that, so the names
        // that are read after it are enough for every page.
        let catalog = async { Ok::<_, Unanswered>(access.catalog(space).await?) };
        let grants = async {
            Ok(if access.is_trusted() {
                access.granted_now(space).await?
            } else {
                access.granted_when(space, (When::Now, moment)).await?
            })
        };
        let (catalog, grants) = match try_join(catalog, grants).await {
            Err(error) if is_unsettled(&error) => {
                unsettled = Some(error);
                continue;
            }
            read => read?,
        };
        // The tables may not have held yet.
        let sight = access.sight(&grants, Tables::Unheeded.of(&catalog));
        let audience = Audience::new(sight.names(), (access.asker(), &grants));
        let given = audience.given(parsed, parameters);
        let query = match given.and_then(|given| Query::new(parsed, sight.names(), &given)) {
            Err(Unfit::System(query)) => {
                let told = access.told((&grants, catalog), &query, parameters);
                return Ok(Left::Whole(told.await?));
            }
            query => query?.in_room(access.room()),
        };
        let graph = Moment::at(access.shards(), space, moment);
        let graph = Tallied::new(&graph);
        let pages = match &sight {
            Sight::Whole(_) => Ok(Pages::of(&query, &graph, FIRST).await),
            Sight::Part(_, view) => {
                let graph = Viewed::new(view, &graph);
                let pages = Pages::of(&query, &graph, FIRST).await;
                graph.sure().map(|()| pages)
            }
        };
        counted.read(graph.rows(), || query.indexes());
        let pages = pages.map_err(Unanswered::from);
        let pages = match pages.and_then(|pages| pages.map_err(Unanswered::from)) {
            Err(error) if is_unsettled(&error) => {
                unsettled = Some(error);
                continue;
            }
            pages => pages?,
        };
        return Ok(Left::Asked(Box::new(Asked {
            moment,
            catalog,
            grants,
            query,
            pages,
        })));
    }
    Err(unsettled.unwrap_or_else(|| Broken::Unread(Error::Contended).into()))
}

impl Asked {
    /// The next page of `space`, which may have no rows though others follow.
    async fn next<S: Shards>(
        &mut self,
        access: &Access<'_, S>,
        space: SpaceId,
        counted: &Counted,
    ) -> Result<Answer, Unanswered> {
        let sight = access.sight(&self.grants, Tables::Unheeded.of(&self.catalog));
        let graph = Moment::at(access.shards(), space, self.moment);
        let graph = Tallied::new(&graph);
        let place = (access, space);
        let answer = async {
            let asked = (&self.query, &mut self.pages);
            let Sight::Part(_, view) = &sight else {
                return page(place, asked, &graph, &sight).await;
            };
            let graph = Viewed::new(view, &graph);
            let answer = page(place, asked, &graph, &sight).await;
            graph.sure()?;
            answer
        };
        // What was taken back since is not told any more.
        let when = (When::Then(self.moment), self.moment);
        let granted = (!access.is_trusted()).then(|| access.granted_when(space, when));
        let (answer, granted) = join(answer, OptionFuture::from(granted)).await;
        counted.read(graph.rows(), || self.query.indexes());
        if granted.transpose()?.is_some_and(|now| now != self.grants) {
            return Err(Broken::Unread(Error::Contended).into());
        }
        let answer = answer?;
        self.pages.told(&answer);
        Ok(answer)
    }
}

/// The next of the `pages` of `query` in `graph`, that of the space, for whoever
/// has `sight` of it.
async fn page<S: Shards, G: Parted<Error = Error>>(
    (access, space): (&Access<'_, S>, SpaceId),
    (query, pages): (&Query, &mut Pages),
    graph: &G,
    sight: &Sight<'_>,
) -> Result<Answer, Unanswered> {
    let found = apart(|| pages.next(query, graph)).await?;
    access.tell(space, found, sight).await
}

/// Whether a shard no longer knew the moment that something was read of.
const fn is_unsettled(error: &Unanswered) -> bool {
    matches!(
        error,
        Unanswered::Broken(Broken::Unread(Error::Unsettled(_)))
            | Unanswered::Catalog(catalogs::Error::Client(Error::Unsettled(_)))
            | Unanswered::Ungranted(Ungranted::Client(Error::Unsettled(_)))
    )
}
