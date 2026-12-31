//! What a connection is to, and what it is set to.

use std::collections::BTreeMap;

use leaph_sql::Setting;
use oleaph_gql::{Path, Value};

use crate::cell::Cell as _;
use crate::object::Oid;

/// The parameter that says what a connection is set to: a record of texts, by
/// the names of the settings in lower case.
pub const SETTINGS: &str = "session.settings";

/// The parameter that says what a connection is doing: a record of columns of
/// `pg_stat_activity`, which are `backend_start`, `xact_start`, `query_start` and
/// `query`.
pub const ACTIVITY: &str = "session.activity";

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
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Session {
    database: String,
    settings: BTreeMap<String, String>,
    activity: Vec<(&'static str, Value)>,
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
            activity: activity(parameters),
        }
    }

    /// Its row in `pg_stat_activity`, but for the number of the database, where it is that of the `user` of such a number,
    /// if anybody says what it is doing. What others do is not told.
    pub(crate) fn active(&self, user: (Option<Oid>, &str)) -> Option<Vec<(&'static str, Value)>> {
        let (_, since) = self
            .activity
            .iter()
            .find(|(name, _)| *name == "query_start")?;
        let program = self.setting("application_name").unwrap_or_default();
        let being = [
            ("datname", self.database().cell()),
            ("usesysid", user.0.cell()),
            ("usename", user.1.cell()),
            ("application_name", program.cell()),
            ("state", "active".cell()),
            ("state_change", since.clone()),
            ("backend_type", "client backend".cell()),
        ];
        Some(
            being
                .into_iter()
                .chain(self.activity.iter().cloned())
                .collect(),
        )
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
    pub(crate) fn path(&self) -> Path {
        self.setting("search_path")
            .map_or_else(Path::default, Path::of)
    }

    /// All that is set.
    pub(crate) fn settings(&self) -> impl Iterator<Item = (&str, &str)> {
        let settings = self.settings.iter();
        settings.map(|(name, value)| (name.as_str(), value.as_str()))
    }
}

/// The columns of `pg_stat_activity` that `parameters` tell.
fn activity(parameters: &BTreeMap<String, Value>) -> Vec<(&'static str, Value)> {
    let Some(Value::Record(doing)) = parameters.get(ACTIVITY) else {
        return Vec::new();
    };
    let doing = ["backend_start", "xact_start", "query_start", "query"].map(|column| {
        let found = doing.iter().find(|(name, _)| name == column);
        (
            column,
            found.map_or(Value::Null, |(_, value)| value.clone()),
        )
    });
    let being = [
        ("pid", Setting::Backend),
        ("client_addr", Setting::Client),
        ("client_port", Setting::ClientPort),
    ]
    .map(|(column, setting)| {
        let found = parameters.get(setting.parameter());
        (column, found.cloned().unwrap_or(Value::Null))
    });
    being.into_iter().chain(doing).collect()
}
