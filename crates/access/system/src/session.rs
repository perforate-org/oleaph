//! Who asks, and what their connection is set to.

use std::collections::BTreeMap;

use leaph_sql::Setting;
use oleaph_gql::{USER, Value};

/// The parameter that says what a connection is set to: a record of texts, by
/// the names of the settings in lower case.
pub const SETTINGS: &str = "session.settings";

/// What everyone is called who does not say.
const SOMEONE: &str = "oleaph";

/// Who asks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Session {
    user: String,
    database: String,
    settings: BTreeMap<String, String>,
}

impl Session {
    /// The one that `parameters` tell of.
    pub(crate) fn of(parameters: &BTreeMap<String, Value>) -> Self {
        let text = |name: &str| {
            if let Some(Value::Text(text)) = parameters.get(name) {
                text.clone()
            } else {
                SOMEONE.to_owned()
            }
        };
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
            user: text(USER),
            database: text(Setting::Database.parameter()),
            settings: settings.collect(),
        }
    }

    /// The name of who asks. All that there is belongs to them.
    pub(crate) fn user(&self) -> &str {
        &self.user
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

    /// All that is set.
    pub(crate) fn settings(&self) -> impl Iterator<Item = (&str, &str)> {
        let settings = self.settings.iter();
        settings.map(|(name, value)| (name.as_str(), value.as_str()))
    }
}
