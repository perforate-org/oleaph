//! A graph held in memory that is asked in the two languages.

use std::collections::BTreeMap;

use leaph_gql::spelling;
use oleaph_gql::{Broken, Explained, Fault, Parsed, Text, Value};

use crate::graph::{Failed, Held};

/// A graph that has nothing at first, asked in the two languages.
pub(crate) struct Asked(Held);

impl Default for Asked {
    fn default() -> Self {
        Self(Held::new(&[], &[], &[]))
    }
}

impl Asked {
    /// The graph.
    pub(crate) const fn held(&self) -> &Held {
        &self.0
    }

    pub(crate) const fn held_mut(&mut self) -> &mut Held {
        &mut self.0
    }

    /// This once the graph is as `change` makes it.
    pub(crate) fn with(self, change: impl FnOnce(Held) -> Held) -> Self {
        Self(change(self.0))
    }

    /// Has what the SQL `text` defines done.
    pub(crate) fn does(&mut self, text: &str) {
        let done = self.0.define(text);
        done.unwrap_or_else(|error| panic!("{text}: {}", self.told(&error)));
    }

    /// Has the indexes that `text` in GQL says made.
    pub(crate) fn indexes(&mut self, text: &str) {
        let done = self.0.index(text);
        done.unwrap_or_else(|error| panic!("{text}: {}", self.told(&error)));
    }

    /// Has the change that `text` in GQL says made.
    pub(crate) fn writes(&mut self, text: &str) {
        let done = self.0.edit(text, &BTreeMap::new());
        let _done = done.unwrap_or_else(|error| panic!("{text}: {}", self.told(&error)));
        assert!(self.0.is_indexed_right(), "{text}");
    }

    /// Has the change that `text` in SQL says made.
    pub(crate) fn changes(&mut self, text: &str) {
        let done = self.0.sql_edit(text);
        let _done = done.unwrap_or_else(|error| panic!("{text}: {}", self.told(&error)));
        assert!(self.0.is_indexed_right(), "{text}");
    }

    /// The rows that `text` in SQL comes to, which changes the graph.
    pub(crate) fn returned(&mut self, text: &str) -> Vec<Vec<Value>> {
        let done = self.0.edits_of(&[Text::sql(text)]);
        let done = done.unwrap_or_else(|error| panic!("{text}: {}", self.told(&error)));
        assert!(self.0.is_indexed_right(), "{text}");
        done.last().unwrap().rows().to_vec()
    }

    /// What `text` in SQL does, as it is explained.
    pub(crate) fn explained(&self, text: &str) -> String {
        self.explained_for(text, &BTreeMap::new())
    }

    /// The same where its parameters are `given`.
    pub(crate) fn explained_for(&self, text: &str, given: &BTreeMap<String, Value>) -> String {
        self.explained_as(&Text::sql(text), given)
    }

    /// What `text` does, as it is explained where its parameters are `given`.
    pub(crate) fn explained_as(&self, text: &Text, given: &BTreeMap<String, Value>) -> String {
        let parsed = Parsed::of(text).unwrap();
        let explained = Explained::of(&parsed, self.0.catalog(), given);
        let explained = explained.unwrap_or_else(|error| panic!("{text:?}: {error}"));
        explained.to_string()
    }

    /// `text` in SQL changes nothing, as `why` says.
    pub(crate) fn change_fails(&mut self, text: &str, why: &str) {
        let error = self.0.sql_edit(text);
        let error = error.err().unwrap_or_else(|| panic!("{text} is done"));
        let told = self.told(&error);
        assert!(told.contains(why), "{text}: {told}");
    }

    /// Has all that `texts` in SQL say done at once.
    pub(crate) fn all(&mut self, texts: &[&str]) -> Result<(), Failed> {
        let texts: Vec<_> = texts.iter().copied().map(Text::sql).collect();
        self.0.edits_of(&texts).map(|_| ())
    }

    /// The rows that `text` in SQL comes to, wherever it is asked.
    pub(crate) fn sql(&self, text: &str) -> Vec<Vec<Value>> {
        let answers = self.0.sql(text, &BTreeMap::new());
        let [one, apart] = answers.unwrap_or_else(|error| panic!("{text}: {error}"));
        assert_eq!(one.rows(), apart.rows(), "{text}");
        one.rows().to_vec()
    }

    /// The query `text` in SQL comes to nothing, as `why` says.
    pub(crate) fn query_fails(&self, text: &str, why: &str) {
        let error = self.0.sql(text, &BTreeMap::new());
        let error = error.err().unwrap_or_else(|| panic!("{text} is answered"));
        let told = error.to_string();
        assert!(told.contains(why), "{text}: {told}");
    }

    /// Each query in SQL of `answers` comes to the rows beside it, written as
    /// `PostgreSQL` writes them.
    pub(crate) fn agrees(&self, answers: &[(&str, &str)]) {
        let mut wrong = Vec::new();
        for (text, wanted) in answers {
            let found = listed(&self.sql(text)).join(" ; ");
            if found != *wanted {
                wrong.push(format!("{text}\n  wanted {wanted}\n  found  {found}"));
            }
        }
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    }

    /// Has `texts` done at once.
    pub(crate) fn together(&mut self, texts: &[&str]) {
        let _told = self.told_together(texts);
    }

    /// Has `texts` done at once: the rows that each query comes to
    /// which answers any.
    pub(crate) fn told_together(&mut self, texts: &[&str]) -> Vec<Vec<Vec<Value>>> {
        let done = self.0.within(texts);
        let done = done.unwrap_or_else(|error| panic!("{texts:?}: {}", self.told(&error)));
        assert!(self.0.is_indexed_right(), "{texts:?}");
        let rows = done.iter().map(|answer| answer.rows().to_vec());
        rows.filter(|rows| !rows.is_empty()).collect()
    }

    /// `texts` come to nothing at once, as `why` says.
    pub(crate) fn not_together(&mut self, texts: &[&str], why: &str) {
        let error = self.0.within(texts);
        let error = error.err().unwrap_or_else(|| panic!("{texts:?} is done"));
        let told = self.told(&error);
        assert!(told.contains(why), "{texts:?}: {told}");
    }

    /// The rows that `text` in GQL comes to.
    pub(crate) fn gql(&self, text: &str) -> Vec<Vec<Value>> {
        let answer = self.0.gql(text, &BTreeMap::new());
        let answer = answer.unwrap_or_else(|error| panic!("{text}: {error}"));
        answer.rows().to_vec()
    }

    /// What the SQL `text` defines comes to nothing, as `why` says.
    pub(crate) fn sql_fails(&mut self, text: &str, why: &str) {
        let error = self.0.define(text);
        let error = error.err().unwrap_or_else(|| panic!("{text} is done"));
        let told = self.told(&error);
        assert!(told.contains(why), "{text}: {told}");
    }

    /// `text` in GQL changes nothing, as `why` says.
    pub(crate) fn gql_fails(&mut self, text: &str, why: &str) {
        let error = self.0.edit(text, &BTreeMap::new());
        let error = error.err().unwrap_or_else(|| panic!("{text} is done"));
        let told = self.told(&error);
        assert!(told.contains(why), "{text}: {told}");
    }

    /// `error` in words.
    pub(crate) fn told(&self, error: &Failed) -> String {
        if let Failed::Fault(Fault::Breach(breach))
        | Failed::Broken(Broken::Fault(Fault::Breach(breach))) = error
        {
            assert!(!breach.to_string().is_empty(), "it is told by numbers too");
            return breach.told(self.0.catalog());
        }
        error.to_string()
    }
}

/// Each of `rows` as `PostgreSQL` writes it.
pub(crate) fn listed(rows: &[Vec<Value>]) -> Vec<String> {
    let rows = rows.iter().map(|row| {
        let row = row.iter().map(spelling::write);
        let row = row.map(|value| value.unwrap_or_else(|| "NULL".to_owned()));
        row.collect::<Vec<_>>().join(" | ")
    });
    rows.collect()
}
