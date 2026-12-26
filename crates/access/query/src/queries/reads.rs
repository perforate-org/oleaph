//! The queries of one who changes nothing.

use std::collections::BTreeMap;
use std::time::Duration;

use oleaph_client::Shards;
use oleaph_crypto::Principal;
use oleaph_gql::{Answer, Parsed, Shape, Text, Value};
use oleaph_shard::NamespaceId;
use oleaph_storage::Deadline;

use super::Queries;
use super::sight::{Reader, When};
use crate::unanswered::Unanswered;

/// The queries of someone who may read what they were granted to see, and
/// change nothing.
#[derive(Debug)]
pub struct Reads<'shards, S> {
    queries: Queries<'shards, S>,
    caller: Option<Principal>,
}

impl<'shards, S: Shards> Reads<'shards, S> {
    /// Those of `queries` that `caller` may ask, who signed that they ask, or
    /// `None`, who did not: what they were not granted to see is not there, as
    /// [`Queries::read_as`] has it.
    #[must_use]
    pub const fn new(queries: Queries<'shards, S>, caller: Option<Principal>) -> Self {
        Self { queries, caller }
    }

    const fn reader(&self) -> Reader<'_> {
        Reader::Caller(self.caller.as_ref())
    }

    /// As [`Queries::read_as`].
    ///
    /// # Errors
    ///
    /// As [`Queries::read_as`].
    pub async fn read(
        &self,
        namespace: NamespaceId,
        text: Text,
        parameters: &BTreeMap<String, Value>,
    ) -> Result<Answer, Unanswered> {
        let caller = self.caller.as_ref();
        let answer = self.queries.read_as(namespace, caller, text, parameters);
        answer.await
    }

    /// As [`Self::read`], of `namespace` as it was at `moment`: each query of
    /// one moment sees the same, whatever changes meanwhile.
    ///
    /// # Errors
    ///
    /// As [`Queries::read_at`], and with
    /// [`Error::Contended`](oleaph_client::Error::Contended) when who sees
    /// what changed since the moment: neither what they might not see then is
    /// told, nor what they may not see any more.
    pub async fn read_at(
        &self,
        (namespace, moment): (NamespaceId, Deadline),
        text: Text,
        parameters: &BTreeMap<String, Value>,
    ) -> Result<Answer, Unanswered> {
        let parsed = Parsed::of(text)?;
        let parameters = &*parsed.timed(parameters, || Duration::from_nanos(moment.nanos()));
        let reader = (self.reader(), When::Then(moment));
        let answer = self.queries.look(namespace, (&parsed, parameters), reader);
        Box::pin(answer).await
    }

    /// As [`Queries::shape`], as far as they see what is declared.
    ///
    /// # Errors
    ///
    /// As [`Queries::shape`].
    pub async fn shape(
        &self,
        namespace: NamespaceId,
        parsed: &Parsed,
    ) -> Result<Shape, Unanswered> {
        let shape = self.queries.shape_for(namespace, parsed, self.reader());
        shape.await
    }
}
