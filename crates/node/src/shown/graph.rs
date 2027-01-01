//! What an operator sees of the graph of a space: what the space granted
//! them, as it would anybody else.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Duration;

use oleaph_crypto::Principal;
use oleaph_meta::SpaceName;
use oleaph_net::{Near, Wall};
use oleaph_query::{Glimpse, Queries, Text, Unanswered, json};
use oleaph_shard::SpaceId;
use serde::{Deserialize, Serialize};
use serde_json::Value as Json;

use super::linking::spelled;
use crate::client::Runs;

/// How many rows of an answer a page shows at most.
const MOST_ROWS: usize = 1000;
/// How long an operator waits for an answer.
const PATIENCE: Duration = Duration::from_secs(30);

/// What an operator asks the graph of a space.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Question {
    #[serde(deserialize_with = "spelled")]
    space: SpaceName,
    language: Language,
    query: String,
    /// The values of its parameters, by their names without the `$`.
    #[serde(default)]
    parameters: BTreeMap<String, Json>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Language {
    /// Or Cypher, as the text says.
    Gql,
    Sql,
}

impl Language {
    /// `query`, in it.
    fn text(self, query: &str) -> Text {
        match self {
            Self::Gql => Text::gql(query),
            Self::Sql => Text::sql(query),
        }
    }
}

/// What it answers.
#[derive(Debug, Default, PartialEq, Eq, Serialize)]
pub struct Found {
    columns: Vec<Json>,
    /// The first of them.
    rows: Vec<Json>,
    rest: Rest,
}

/// What an answer has besides its first rows.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
enum Rest {
    #[default]
    None,
    Some,
}

/// How much of a graph an operator may see.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
enum Sees {
    Nothing,
    Something,
}

/// The labels that an operator sees something of.
#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct Labels {
    sees: Sees,
    nodes: Vec<String>,
    edges: Vec<String>,
}

/// The graphs of the spaces, for the operators of a node.
#[derive(Debug)]
pub(crate) struct Graphs {
    runs: Arc<Runs>,
    /// The spaces whose graph anybody may ask over HTTP.
    open: BTreeSet<SpaceName>,
}

impl Graphs {
    /// Those that `runs` asks, of which the spaces `open` answer anybody.
    pub(crate) const fn new(runs: Arc<Runs>, open: BTreeSet<SpaceName>) -> Self {
        Self { runs, open }
    }

    /// What `by` may ask of `space`. Where nobody granted anything, that is
    /// all of one that is open to everybody, and nothing of another.
    async fn asked_by(&self, by: &Principal, space: SpaceId) -> Queries<'_, Client> {
        let queries = self.runs.queries();
        for name in &self.open {
            if self.runs.space(name).await == Some(space) {
                return queries.by(Some(*by));
            }
        }
        queries.granted(*by)
    }

    /// The labels of `space` that `by` sees something of, or why they are not
    /// to be had.
    pub(super) async fn labels(&self, by: &Principal, space: SpaceId) -> Result<Labels, String> {
        let queries = self.asked_by(by, space).await;
        let labels = in_time(queries.labels(space)).await?;
        Ok(Labels {
            sees: match labels.glimpse() {
                Glimpse::Nothing => Sees::Nothing,
                Glimpse::Something => Sees::Something,
            },
            nodes: labels.nodes().to_vec(),
            edges: labels.edges().to_vec(),
        })
    }

    /// What `question` is answered with if `by` asks it, or why it is not.
    pub(super) async fn answer(&self, by: &Principal, question: Question) -> Result<Found, String> {
        let Question {
            space,
            language,
            query,
            parameters,
        } = question;
        let id = self.runs.space(&space).await;
        let id = id.ok_or_else(|| format!("there is no space {space}"))?;
        let parameters = parameters.iter();
        let parameters = parameters.map(|(name, value)| (name.clone(), json::read(value)));
        let parameters = parameters.collect();
        let queries = self.asked_by(by, id).await;
        in_time(first(&queries, id, (language.text(&query), &parameters))).await
    }
}

/// How a node asks the shards.
type Client = oleaph_client::Client<Near, Wall>;

/// The first rows that `space` answers `text` with `parameters` with.
async fn first(
    queries: &Queries<'_, Client>,
    space: SpaceId,
    (text, parameters): (Text, &BTreeMap<String, oleaph_query::Value>),
) -> Result<Found, Unanswered> {
    let mut pages = queries.paged(space, text, parameters).await?;
    let mut found = Found::default();
    while found.rows.len() <= MOST_ROWS {
        let Some(page) = pages.next().await? else {
            break;
        };
        let mut page = json::answer(&page);
        found.columns = listed(page.get_mut("columns"));
        found.rows.extend(listed(page.get_mut("rows")));
    }
    if found.rows.len() > MOST_ROWS {
        found.rest = Rest::Some;
        found.rows.truncate(MOST_ROWS);
    }
    Ok(found)
}

/// What the list `json` has, which it has no more.
fn listed(json: Option<&mut Json>) -> Vec<Json> {
    match json.map(Json::take) {
        Some(Json::Array(entries)) => entries,
        Some(Json::Null | Json::Bool(_) | Json::Number(_) | Json::String(_) | Json::Object(_))
        | None => Vec::new(),
    }
}

/// What `asking` comes to, or why it came to nothing so far.
async fn in_time<T>(asking: impl Future<Output = Result<T, Unanswered>>) -> Result<T, String> {
    match tokio::time::timeout(PATIENCE, asking).await {
        Ok(answer) => answer.map_err(|error| error.to_string()),
        Err(_late) => Err(format!("no answer within {} seconds", PATIENCE.as_secs())),
    }
}
