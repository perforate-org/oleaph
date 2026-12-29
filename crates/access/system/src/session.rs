//! What a connection is to, and what it is set to.

use std::collections::BTreeMap;

use leaph_sql::Setting;
use oleaph_gql::Value;

use crate::home::Searched;

/// The parameter that says what a connection is set to: a record of texts, by
/// the names of the settings in lower case.
pub const SETTINGS: &str = "session.settings";

/// What everyone and everything is called where nobody says.
pub(crate) const SOMEONE: &str = "oleaph";

/// The text that `parameters` have by `name`.
pub(crate) fn text<'p>(parameters: &'p BTreeMap<String, Value>, name: &str) -> Option<&'p str> {
    if let Some(Value::Text(text)) = parameters.get(name) {
        Some(text)
    } else {
        None
    }
}

/// A connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Session {
    database: String,
    settings: BTreeMap<String, String>,
}

impl Session {
    /// The one that `parameters` tell of.
    pub(crate) fn of(parameters: &BTreeMap<String, Value>) -> Self {
        let settings = match parameters.get(SETTINGS) {
            Some(Value::Record(settings)) => settings.as_slice(),
            _ => &[],
        };
        let settings = settings.iter().filter_map(|(name, value)| {
            if let Value::Text(value) = value {
                Some((name.clone(), value.clone()))
            } else {
                None
            }
        });
        Self {
            database: text(parameters, Setting::Database.parameter())
                .unwrap_or(SOMEONE)
                .to_owned(),
            settings: settings.collect(),
        }
    }

    /// The database that they are connected to.
    pub(crate) fn database(&self) -> &str {
        &self.database
    }

    /// What `name` is set to.
    pub(crate) fn setting(&self, name: &str) -> Option<&str> {
        let set = self.settings.get(&name.to_ascii_lowercase());
        set.map(String::as_str)
    }

    /// Where names are looked for that do not say their schema.
    pub(crate) fn searched(&self) -> Searched {
        self.setting("search_path")
            .map_or_else(Searched::default, Searched::of)
    }

    /// All that is set.
    pub(crate) fn settings(&self) -> impl Iterator<Item = (&str, &str)> {
        let settings = self.settings.iter();
        settings.map(|(name, value)| (name.as_str(), value.as_str()))
    }
}
