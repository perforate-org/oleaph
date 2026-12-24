//! What a connection is set to.

use std::collections::BTreeMap;

use leaph_sql::Access;

use crate::refusal::{Refusal, State};

/// The version of `PostgreSQL` whose clients are answered as they expect.
const VERSION: &str = concat!("16.0 (OleaphDB ", env!("CARGO_PKG_VERSION"), ")");

/// The settings that a client is told as it connects.
const TOLD: [(&str, &str); 11] = [
    ("server_version", VERSION),
    ("server_encoding", "UTF8"),
    ("client_encoding", "UTF8"),
    ("DateStyle", "ISO, MDY"),
    ("TimeZone", "UTC"),
    ("IntervalStyle", "postgres"),
    ("integer_datetimes", "on"),
    ("standard_conforming_strings", "on"),
    ("is_superuser", "off"),
    ("in_hot_standby", "off"),
    ("default_transaction_read_only", "off"),
];

/// The other ones that it may ask for.
const ASKED: [(&str, &str); 4] = [
    ("server_version_num", "160000"),
    ("transaction_isolation", "serializable"),
    ("default_transaction_isolation", "serializable"),
    ("max_identifier_length", "255"),
];

/// Those that say how a client wants to be answered, or for how long: they
/// are kept, and change nothing that it would notice.
const IDLE: [&str; 6] = [
    "application_name",
    "extra_float_digits",
    "bytea_output",
    "client_min_messages",
    "search_path",
    "row_security",
];

/// The settings of a connection.
#[derive(Debug, Default)]
pub(crate) struct Settings {
    /// Those that the client set, by their names in lower case.
    set: BTreeMap<String, String>,
    /// What transactions that do not say may do.
    transactions: Access,
}

/// What a client is told once it set something.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Heard {
    /// Nothing.
    Quiet,
    /// The new value, as it is told each that it is told as it connects.
    Changed(&'static str, String),
    /// That it changes nothing.
    Idle(Refusal),
}

impl Settings {
    /// Those that a client is told as it connects.
    pub(crate) fn told(&self) -> impl Iterator<Item = (&'static str, &str)> {
        let name = self.set.get(APPLICATION).map_or("", String::as_str);
        TOLD.into_iter().chain([(APPLICATION, name)])
    }

    /// The value of `name`.
    ///
    /// # Errors
    ///
    /// When there is no such setting.
    pub(crate) fn get(&self, name: &str) -> Result<&str, Refusal> {
        let is_called = |known: &str| known.eq_ignore_ascii_case(name);
        if let Some(value) = self.set.get(&name.to_ascii_lowercase()) {
            return Ok(value);
        }
        let mut fixed = TOLD.iter().chain(&ASKED);
        let fixed = fixed.find(|(known, _)| is_called(known));
        if let Some((_, value)) = fixed {
            return Ok(value);
        }
        if IDLE.iter().any(|known| is_called(known)) {
            return Ok("");
        }
        let said = format!("unrecognized configuration parameter \"{name}\"");
        Err(Refusal::new(State::NoSetting, said))
    }

    /// Sets `name` to `value`, or back to what it is at first.
    ///
    /// # Errors
    ///
    /// When it is always what it is.
    pub(crate) fn set(&mut self, name: &str, value: Option<String>) -> Result<Heard, Refusal> {
        let name = name.to_ascii_lowercase();
        let Some(value) = value else {
            let _was = self.set.remove(&name);
            return Ok(if name == APPLICATION {
                Heard::Changed(APPLICATION, String::new())
            } else {
                Heard::Quiet
            });
        };
        let mut fixed = TOLD.iter().chain(&ASKED);
        if let Some((called, only)) = fixed.find(|(known, _)| known.eq_ignore_ascii_case(&name)) {
            if is_same(&name, &value, only) {
                return Ok(Heard::Quiet);
            }
            let said = format!("{called} is always {only}");
            // Times say their zone, so a client reads them right in any.
            return if name == "timezone" {
                Ok(Heard::Idle(Refusal::notice(said)))
            } else {
                Err(Refusal::new(State::BadSetting, said))
            };
        }
        let is_idle = IDLE.contains(&name.as_str());
        let heard = if name == APPLICATION {
            Heard::Changed(APPLICATION, value.clone())
        } else if is_idle {
            Heard::Quiet
        } else {
            Heard::Idle(Refusal::notice(format!("setting {name} changes nothing")))
        };
        let _was = self.set.insert(name, value);
        Ok(heard)
    }

    /// Sets everything back to what it is at first.
    pub(crate) fn reset(&mut self) {
        *self = Self::default();
    }

    /// What a transaction may do that says `access` of itself.
    pub(crate) const fn access(&self, access: Access) -> Access {
        if matches!(access, Access::Unsaid) {
            self.transactions
        } else {
            access
        }
    }

    /// The transactions from now on are to be of `access`.
    pub(crate) const fn set_access(&mut self, access: Access) {
        self.transactions = access;
    }
}

const APPLICATION: &str = "application_name";

/// Whether `value` says of `name` that it is to be `only`, in other words.
fn is_same(name: &str, value: &str, only: &str) -> bool {
    let bare = |text: &str| {
        let letters = text
            .chars()
            .filter(|letter| !matches!(letter, '-' | '_' | ' '));
        letters.collect::<String>().to_ascii_lowercase()
    };
    let (value, only) = (bare(value), bare(only));
    match name {
        "client_encoding" => matches!(value.as_str(), "utf8" | "unicode"),
        // The order of day and month is that of dates which are not ISO.
        "datestyle" => value.starts_with("iso"),
        "timezone" => matches!(value.as_str(), "utc" | "gmt" | "etc/utc" | "0" | "z"),
        _ => {
            let is_on = matches!(value.as_str(), "on" | "true" | "1" | "yes");
            let is_off = matches!(value.as_str(), "off" | "false" | "0" | "no");
            value == only || (only == "on" && is_on) || (only == "off" && is_off)
        }
    }
}

#[cfg(test)]
mod tests {
    use leaph_sql::Access;

    use super::{Heard, Settings};

    fn set(settings: &mut Settings, name: &str, value: &str) -> Option<Heard> {
        settings.set(name, Some(value.to_owned())).ok()
    }

    #[test]
    fn what_is_set_is_shown() {
        let mut settings = Settings::default();
        assert_eq!(settings.get("application_name"), Ok(""));
        let changed = Heard::Changed("application_name", "psql".to_owned());
        assert_eq!(
            set(&mut settings, "Application_Name", "psql"),
            Some(changed)
        );
        assert_eq!(settings.get("application_name"), Ok("psql"));
        assert!(
            settings
                .told()
                .any(|told| told == ("application_name", "psql"))
        );
        assert_eq!(
            set(&mut settings, "search_path", "public"),
            Some(Heard::Quiet)
        );
        assert_eq!(settings.get("search_path"), Ok("public"));
        let back = Heard::Changed("application_name", String::new());
        assert_eq!(settings.set("application_name", None), Ok(back));
        assert_eq!(settings.get("application_name"), Ok(""));
        settings.reset();
        assert_eq!(settings.get("search_path"), Ok(""));
        assert!(settings.get("nothing").is_err());
    }

    #[test]
    fn what_is_always_the_same_may_be_set_to_that() {
        let mut settings = Settings::default();
        for (name, value) in [
            ("client_encoding", "utf-8"),
            ("client_encoding", "UNICODE"),
            ("datestyle", "ISO"),
            ("timezone", "Etc/UTC"),
            ("standard_conforming_strings", "true"),
            ("default_transaction_read_only", "0"),
            ("transaction_isolation", "SERIALIZABLE"),
        ] {
            assert_eq!(
                set(&mut settings, name, value),
                Some(Heard::Quiet),
                "{name}"
            );
        }
        for (name, value) in [
            ("client_encoding", "LATIN1"),
            ("datestyle", "German"),
            ("standard_conforming_strings", "off"),
            ("server_version", "9"),
        ] {
            assert_eq!(set(&mut settings, name, value), None, "{name}");
        }
        let zone = set(&mut settings, "TimeZone", "Asia/Tokyo");
        assert!(matches!(zone, Some(Heard::Idle(_))));
        assert_eq!(settings.get("timezone"), Ok("UTC"));
        let strange = set(&mut settings, "statement_timeout", "5s");
        assert!(matches!(strange, Some(Heard::Idle(_))));
        assert_eq!(settings.get("statement_timeout"), Ok("5s"));
    }

    #[test]
    fn a_transaction_is_as_the_connection_says_unless_it_says() {
        let mut settings = Settings::default();
        assert_eq!(settings.access(Access::Unsaid), Access::Unsaid);
        settings.set_access(Access::ReadOnly);
        assert_eq!(settings.access(Access::Unsaid), Access::ReadOnly);
        assert_eq!(settings.access(Access::ReadWrite), Access::ReadWrite);
    }
}
