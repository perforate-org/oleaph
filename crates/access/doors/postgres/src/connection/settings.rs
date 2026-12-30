//! What a connection is set to.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::time::Duration;

use leaph_gql::spelling::IntervalStyle;
use leaph_gql::value::network::Network;
use leaph_gql::value::search::Language;
use leaph_gql_eval::postgres::SessionZone;
use leaph_sql::{Access, Setting};
use oleaph_query::{INTERVALS, Path, USER, Value, ZONE, time};
use oleaph_system::{ACTIVITY, SETTINGS};

use crate::frame::Key;
use crate::refusal::{Refusal, State};
use crate::startup::Startup;

/// The version of `PostgreSQL` whose clients are answered as they expect.
const VERSION: &str = concat!("16.0 (Oleaph DB ", env!("CARGO_PKG_VERSION"), ")");

/// What a statement is told that asks about the connection.
#[derive(Debug)]
pub(super) struct Presence {
    /// By the names of the parameters that it asks for.
    told: BTreeMap<String, Value>,
    /// When it began.
    since: Duration,
}

impl Presence {
    /// That of the connection which began as `startup` says `since` the Unix epoch, and
    /// which `key` names.
    pub(super) fn new(startup: &Startup, key: Key, since: Duration) -> Self {
        let version = format!("PostgreSQL {VERSION}");
        let said = [
            (USER, startup.user.as_str()),
            (Setting::Version.parameter(), version.as_str()),
            (Setting::Database.parameter(), startup.database.as_str()),
        ];
        let said = said.map(|(name, value)| (name.to_owned(), Value::Text(value.to_owned())));
        let client = startup.ends.map(|ends| ends.client);
        let server = startup.ends.map(|ends| ends.server);
        let address = |end: Option<SocketAddr>| {
            end.map_or(Value::Null, |end| Value::Inet(Network::host(end.ip())))
        };
        let port = |end: Option<SocketAddr>| {
            end.map_or(Value::Null, |end| Value::Int32(i32::from(end.port())))
        };
        let found = [
            (Setting::Backend, Value::Int32(key.process.cast_signed())),
            (Setting::Client, address(client)),
            (Setting::ClientPort, port(client)),
            (Setting::Server, address(server)),
            (Setting::ServerPort, port(server)),
        ];
        let found = found.map(|(setting, value)| (setting.parameter().to_owned(), value));
        let told = said.into_iter().chain(found);
        Self {
            told: told.chain(searched(SEARCHED.1)).collect(),
            since,
        }
    }

    /// Whether the client is who is called `name`.
    pub(super) fn is_of(&self, name: &str) -> bool {
        matches!(self.told.get(USER), Some(Value::Text(user)) if user == name)
    }

    /// The same with these `settings`, for the statement `text` that is asked `now`,
    /// within a transaction that began at `begun`.
    pub(super) fn during(
        &self,
        settings: &Settings,
        text: &str,
        (now, begun): (Duration, Duration),
    ) -> BTreeMap<String, Value> {
        let activity = [
            ("backend_start", time(self.since)),
            ("query", Value::Text(text.to_owned())),
            ("query_start", time(now)),
            ("xact_start", time(begun)),
        ];
        let activity = activity.map(|(name, value)| (name.to_owned(), value));
        let mut told = self.told.clone();
        told.extend([
            (SETTINGS.to_owned(), settings.all()),
            (ACTIVITY.to_owned(), Value::Record(activity.into())),
        ]);
        told
    }
}

/// The parameters that tell of the schemas whose names need not say them, where they
/// are looked for in `path`.
fn searched(path: &str) -> [(String, Value); 2] {
    let settings = [Setting::Schema, Setting::Schemas];
    settings.map(|setting| (setting.parameter().to_owned(), Value::Text(path.to_owned())))
}

/// The parameter that tells of the language `name`, in which a text is searched where none is said.
fn language(name: &str) -> (String, Value) {
    let name = name.to_ascii_lowercase();
    let name = name.strip_prefix("pg_catalog.").unwrap_or(&name);
    (
        Setting::Search.parameter().to_owned(),
        Value::Text(name.to_owned()),
    )
}

/// The settings that a client is told as it connects.
const TOLD: [(&str, &str); 11] = [
    ("server_version", VERSION),
    ("server_encoding", "UTF8"),
    ("client_encoding", "UTF8"),
    ("DateStyle", "ISO, MDY"),
    (TIME_ZONE, "UTC"),
    (INTERVAL_STYLE, "postgres"),
    ("integer_datetimes", "on"),
    ("standard_conforming_strings", "on"),
    ("is_superuser", "off"),
    ("in_hot_standby", "off"),
    (READ_ONLY, "off"),
];

/// The other ones that it may ask for.
const ASKED: [(&str, &str); 7] = [
    // Nothing is compiled before it runs.
    ("jit", "off"),
    ("default_table_access_method", "heap"),
    ("server_version_num", "160000"),
    ("transaction_isolation", "serializable"),
    ("default_transaction_isolation", "serializable"),
    ("max_identifier_length", "255"),
    ("max_index_keys", "32"),
];

/// Those that say how a client wants to be answered, or for how long: they
/// are kept, and change nothing that it would notice.
const IDLE: [&str; 5] = [
    "application_name",
    "extra_float_digits",
    "bytea_output",
    "client_min_messages",
    "row_security",
];

/// How long a statement waits for a lock: for good, at first.
const PATIENCE: (&str, &str) = ("lock_timeout", "0");

/// Where names are looked for that do not say their schema.
const SEARCHED: (&str, &str) = ("search_path", "\"$user\", public");

/// The language in which a text is searched where none is said.
const LANGUAGE: (&str, &str) = ("default_text_search_config", "pg_catalog.english");

/// The settings of a connection.
#[derive(Debug, Default)]
pub(super) struct Settings {
    /// Those that the client set, by their names in lower case.
    set: BTreeMap<String, String>,
    /// The zone that its clocks are set to, and how it has intervals written;
    /// `None` when that is UTC, by whatever name, and as they are at first.
    zone: Option<SessionZone>,
}

/// What a client is told once it set something.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Heard {
    /// Nothing.
    Quiet,
    /// The new value, as it is told each that it is told as it connects.
    Changed(&'static str, String),
    /// That it changes nothing.
    Idle(Refusal),
}

impl Settings {
    /// Those by which all names are told of with their schemas, whatever a client set.
    pub(super) fn plain() -> Self {
        Self {
            set: BTreeMap::from([(SEARCHED.0.to_owned(), String::new())]),
            zone: None,
        }
    }

    /// Those that a client is told as it connects.
    pub(super) fn told(&self) -> impl Iterator<Item = (&'static str, &str)> {
        let told = TOLD.into_iter().chain([(APPLICATION, "")]);
        told.map(|(name, first)| (name, self.set.get(name).map_or(first, String::as_str)))
    }

    /// All of them, as a statement is told that asks about them.
    pub(super) fn all(&self) -> Value {
        let fixed = TOLD.into_iter().chain(ASKED);
        let first = fixed
            .chain(IDLE.map(|name| (name, "")))
            .chain([PATIENCE, SEARCHED, LANGUAGE]);
        let mut all: BTreeMap<_, _> = first
            .map(|(name, value)| (name.to_ascii_lowercase(), value))
            .collect();
        let set = self.set.iter();
        all.extend(set.map(|(name, value)| (name.clone(), value.as_str())));
        let all = all.into_iter();
        let all = all.map(|(name, value)| (name, Value::Text(value.to_owned())));
        Value::Record(all.collect())
    }

    /// The value of `name`.
    ///
    /// # Errors
    ///
    /// When there is no such setting.
    pub(super) fn get(&self, name: &str) -> Result<&str, Refusal> {
        let is_called = |known: &str| known.eq_ignore_ascii_case(name);
        if let Some(value) = self.set.get(&name.to_ascii_lowercase()) {
            return Ok(value);
        }
        let mut fixed = TOLD
            .iter()
            .chain(&ASKED)
            .chain([&PATIENCE, &SEARCHED, &LANGUAGE]);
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
    pub(super) fn set(&mut self, name: &str, value: Option<String>) -> Result<Heard, Refusal> {
        let name = name.to_ascii_lowercase();
        let Some(value) = value else {
            let _was = self.set.remove(&name);
            return Ok(match name.as_str() {
                APPLICATION => Heard::Changed(APPLICATION, String::new()),
                READ_ONLY => Heard::Changed(READ_ONLY, OFF.to_owned()),
                CLOCKS => {
                    self.settle();
                    Heard::Changed(TIME_ZONE, "UTC".to_owned())
                }
                STYLE => {
                    self.settle();
                    Heard::Changed(INTERVAL_STYLE, IntervalStyle::default().name().to_owned())
                }
                _ => Heard::Quiet,
            });
        };
        if name == READ_ONLY {
            let value = [ON, OFF]
                .into_iter()
                .find(|only| is_same(&name, &value, only));
            let value = value.ok_or_else(|| {
                let said = format!("{READ_ONLY} is {ON} or {OFF}");
                Refusal::new(State::BadSetting, said)
            })?;
            let _was = self.set.insert(name, value.to_owned());
            return Ok(Heard::Changed(READ_ONLY, value.to_owned()));
        }
        if name == CLOCKS {
            let zone = SessionZone::named(&value).ok_or_else(|| {
                let said = format!("invalid value for parameter \"{TIME_ZONE}\": \"{value}\"");
                Refusal::new(State::BadSetting, said)
            })?;
            let called = zone.name().to_owned();
            let _was = self.set.insert(name, called.clone());
            self.settle();
            return Ok(Heard::Changed(TIME_ZONE, called));
        }
        if name == STYLE {
            let style = IntervalStyle::named(&value).ok_or_else(|| {
                let said = format!("invalid value for parameter \"{INTERVAL_STYLE}\": \"{value}\"");
                Refusal::new(State::BadSetting, said)
            })?;
            let called = style.name().to_owned();
            let _was = self.set.insert(name, called.clone());
            self.settle();
            return Ok(Heard::Changed(INTERVAL_STYLE, called));
        }
        if name == PATIENCE.0 {
            if length(&value).is_none() {
                let said = format!("invalid value for parameter \"{name}\": \"{value}\"");
                return Err(Refusal::new(State::BadSetting, said));
            }
            let _was = self.set.insert(name, value);
            return Ok(Heard::Quiet);
        }
        if name == LANGUAGE.0 {
            let Value::Text(called) = language(&value).1 else {
                return Ok(Heard::Quiet);
            };
            if Language::named(&called).is_none() {
                let said = format!("invalid value for parameter \"{name}\": \"{value}\"");
                return Err(Refusal::new(State::BadSetting, said));
            }
            let _was = self.set.insert(name, format!("pg_catalog.{called}"));
            return Ok(Heard::Quiet);
        }
        let mut fixed = TOLD.iter().chain(&ASKED);
        if let Some((called, only)) = fixed.find(|(known, _)| known.eq_ignore_ascii_case(&name)) {
            if is_same(&name, &value, only) {
                return Ok(Heard::Quiet);
            }
            let said = format!("{called} is always {only}");
            // What is compiled is as fast as it is.
            return if name == "jit" {
                Ok(Heard::Idle(Refusal::notice(said)))
            } else {
                Err(Refusal::new(State::BadSetting, said))
            };
        }
        let is_idle = IDLE.contains(&name.as_str()) || name == SEARCHED.0;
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

    /// Has the zone be what is set.
    fn settle(&mut self) {
        let said = |name| self.set.get(name).map(String::as_str);
        let zone = said(CLOCKS).and_then(SessionZone::named);
        let style = said(STYLE).and_then(IntervalStyle::named);
        let zone = zone.unwrap_or_default().writing(style.unwrap_or_default());
        self.zone = Some(zone).filter(|zone| !zone.is_usual());
    }

    /// Sets everything back to what it is at first.
    pub(super) fn reset(&mut self) {
        *self = Self::default();
    }

    /// The zone that its clocks are set to, and how it has intervals written,
    /// unless that is UTC and as they are at first.
    pub(super) const fn zone(&self) -> Option<&SessionZone> {
        self.zone.as_ref()
    }

    /// How long a statement waits for a lock, unless that is for good.
    pub(super) fn patience(&self) -> Option<Duration> {
        let set = self.set.get(PATIENCE.0)?;
        length(set).filter(|length| !length.is_zero())
    }

    /// Where names are looked for that do not say their schema.
    pub(super) fn path(&self) -> Path {
        let set = self.set.get(SEARCHED.0);
        Path::of(set.map_or(SEARCHED.1, String::as_str))
    }

    /// `parameters`, and the zone and the schema that a statement is to go by.
    pub(super) fn placed<'p>(
        &self,
        parameters: Cow<'p, BTreeMap<String, Value>>,
    ) -> Cow<'p, BTreeMap<String, Value>> {
        let path = self.set.get(SEARCHED.0);
        let searched_in = self.set.get(LANGUAGE.0);
        if self.zone.is_none() && path.is_none() && searched_in.is_none() {
            return parameters;
        }
        let mut placed = parameters.into_owned();
        if let Some(zone) = &self.zone {
            let zone = Value::Text(zone.name().to_owned());
            let _own = placed.insert(ZONE.to_owned(), zone);
        }
        if let Some(style) = self.set.get(STYLE) {
            let _own = placed.insert(INTERVALS.to_owned(), Value::Text(style.clone()));
        }
        if let Some(path) = path {
            placed.extend(searched(path));
        }
        if let Some(name) = searched_in {
            placed.extend([language(name)]);
        }
        Cow::Owned(placed)
    }

    /// What a transaction may do that says `access` of itself.
    pub(super) fn access(&self, access: Access) -> Access {
        let is_read_only = self.set.get(READ_ONLY).is_some_and(|value| value == ON);
        if access == Access::Unsaid && is_read_only {
            Access::ReadOnly
        } else {
            access
        }
    }

    /// The setting that transactions which do not say may do `access`, if
    /// that says anything, and its value.
    pub(super) const fn of_access(access: Access) -> Option<(&'static str, &'static str)> {
        if matches!(access, Access::Unsaid) {
            return None;
        }
        let is_read_only = matches!(access, Access::ReadOnly);
        Some((READ_ONLY, if is_read_only { ON } else { OFF }))
    }
}

const APPLICATION: &str = "application_name";

/// The zone of the clocks, as a client is told of it and as it is kept.
const TIME_ZONE: &str = "TimeZone";
const CLOCKS: &str = "timezone";

/// How intervals are written, as a client is told of it and as it is kept.
const INTERVAL_STYLE: &str = "IntervalStyle";
const STYLE: &str = "intervalstyle";

/// Whether transactions that do not say only read.
const READ_ONLY: &str = "default_transaction_read_only";
const ON: &str = "on";
const OFF: &str = "off";

/// How long `text` says, a number of milliseconds or of the unit after it.
fn length(text: &str) -> Option<Duration> {
    let text = text.trim();
    let digits = text.find(|letter: char| !letter.is_ascii_digit());
    let (number, unit) = text.split_at_checked(digits.unwrap_or(text.len()))?;
    let number = number.parse::<u64>().ok()?;
    let micros = match unit.trim() {
        "us" => 1,
        "" | "ms" => 1_000,
        "s" => 1_000_000,
        "min" => 60_000_000,
        "h" => 3_600_000_000,
        "d" => 86_400_000_000,
        _ => return None,
    };
    number.checked_mul(micros).map(Duration::from_micros)
}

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
        _ => {
            let is_on = matches!(value.as_str(), "on" | "true" | "1" | "yes");
            let is_off = matches!(value.as_str(), "off" | "false" | "0" | "no");
            value == only || (only == "on" && is_on) || (only == "off" && is_off)
        }
    }
}

#[cfg(test)]
mod tests {
    use std::borrow::Cow;
    use std::collections::BTreeMap;
    use std::time::Duration;

    use leaph_sql::Access;
    use oleaph_query::{INTERVALS, Value, ZONE};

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
        assert_eq!(settings.get("search_path"), Ok("\"$user\", public"));
        // It may be nowhere.
        let nowhere = set(&mut settings, "search_path", "");
        assert_eq!(nowhere, Some(Heard::Quiet));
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
            ("standard_conforming_strings", "true"),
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
        let strange = set(&mut settings, "statement_timeout", "5s");
        assert!(matches!(strange, Some(Heard::Idle(_))));
        assert_eq!(settings.get("statement_timeout"), Ok("5s"));
    }

    #[test]
    fn the_clocks_are_set_to_a_zone() {
        let mut settings = Settings::default();
        let nothing = BTreeMap::new();
        let placed = |of: &Settings| {
            let placed = of.placed(Cow::Borrowed(&nothing));
            placed.get(ZONE).cloned()
        };
        assert_eq!(settings.get("TimeZone"), Ok("UTC"));
        assert_eq!(placed(&settings), None);
        for (spelt, name) in [("asia/tokyo", "Asia/Tokyo"), ("-3", "<-03>+03")] {
            let heard = Heard::Changed("TimeZone", name.to_owned());
            assert_eq!(set(&mut settings, "TIMEZONE", spelt), Some(heard));
            assert_eq!(settings.get("timezone"), Ok(name));
            assert_eq!(placed(&settings), Some(Value::Text(name.to_owned())));
        }
        assert_eq!(set(&mut settings, "timezone", "Mars/One"), None);
        assert_eq!(settings.get("timezone"), Ok("<-03>+03"));
        let heard = Heard::Changed("TimeZone", "Etc/UTC".to_owned());
        assert_eq!(set(&mut settings, "timezone", "Etc/UTC"), Some(heard));
        assert_eq!(placed(&settings), None);
        let _tokyo = set(&mut settings, "timezone", "Asia/Tokyo");
        let back = Heard::Changed("TimeZone", "UTC".to_owned());
        assert_eq!(settings.set("TimeZone", None), Ok(back));
        assert_eq!(placed(&settings), None);
        let _again = set(&mut settings, "timezone", "Asia/Tokyo");
        settings.reset();
        assert_eq!(settings.zone(), None);
    }

    #[test]
    fn intervals_are_written_as_is_set() {
        let mut settings = Settings::default();
        let nothing = BTreeMap::new();
        let placed = |of: &Settings| {
            let placed = of.placed(Cow::Borrowed(&nothing));
            [ZONE, INTERVALS].map(|name| match placed.get(name) {
                Some(Value::Text(said)) => said.clone(),
                _ => String::new(),
            })
        };
        assert_eq!(settings.get("IntervalStyle"), Ok("postgres"));
        let heard = Heard::Changed("IntervalStyle", "iso_8601".to_owned());
        let set_now = set(&mut settings, "INTERVALSTYLE", "ISO_8601");
        assert_eq!(set_now, Some(heard));
        assert_eq!(settings.get("intervalstyle"), Ok("iso_8601"));
        assert_eq!(placed(&settings), ["UTC", "iso_8601"]);
        assert_eq!(set(&mut settings, "intervalstyle", "iso"), None);
        let _tokyo = set(&mut settings, "timezone", "Asia/Tokyo");
        assert_eq!(placed(&settings), ["Asia/Tokyo", "iso_8601"]);
        assert!(settings.set("timezone", None).is_ok());
        assert_eq!(placed(&settings), ["UTC", "iso_8601"]);
        let _again = set(&mut settings, "timezone", "Asia/Tokyo");
        let back = Heard::Changed("IntervalStyle", "postgres".to_owned());
        assert_eq!(settings.set("intervalstyle", None), Ok(back));
        assert_eq!(placed(&settings), ["Asia/Tokyo", ""]);
        let _utc = set(&mut settings, "timezone", "UTC");
        let _first = set(&mut settings, "intervalstyle", "postgres");
        assert_eq!(settings.zone(), None);
    }

    #[test]
    fn a_transaction_is_as_the_connection_says_unless_it_says() {
        let mut settings = Settings::default();
        assert_eq!(settings.access(Access::Unsaid), Access::Unsaid);
        assert_eq!(Settings::of_access(Access::Unsaid), None);
        let (name, on) = Settings::of_access(Access::ReadOnly).unwrap();
        let on_now = Heard::Changed("default_transaction_read_only", "on".to_owned());
        assert_eq!(set(&mut settings, name, on), Some(on_now));
        assert_eq!(settings.access(Access::Unsaid), Access::ReadOnly);
        assert_eq!(settings.access(Access::ReadWrite), Access::ReadWrite);
        assert!(settings.told().any(|told| told == (name, "on")));
        let (_, off) = Settings::of_access(Access::ReadWrite).unwrap();
        for value in [off, "0", "False"] {
            let heard = Heard::Changed("default_transaction_read_only", "off".to_owned());
            assert_eq!(set(&mut settings, name, value), Some(heard), "{value}");
        }
        assert_eq!(settings.access(Access::Unsaid), Access::Unsaid);
        assert_eq!(set(&mut settings, name, "maybe"), None);
        let _on = set(&mut settings, name, "yes");
        let back = Heard::Changed("default_transaction_read_only", "off".to_owned());
        assert_eq!(settings.set(name, None), Ok(back));
        assert_eq!(settings.get(name), Ok("off"));
    }

    #[test]
    fn a_lock_is_waited_for_as_long_as_is_set() {
        let mut settings = Settings::default();
        assert_eq!(settings.patience(), None);
        for (said, micros) in [
            ("7us", 7),
            ("7", 7_000),
            (" 7 ms ", 7_000),
            ("7s", 7_000_000),
            ("7min", 420_000_000),
            ("2h", 7_200_000_000),
            ("2d", 172_800_000_000),
        ] {
            assert!(set(&mut settings, "Lock_Timeout", said).is_some(), "{said}");
            let patience = settings.patience();
            assert_eq!(patience, Some(Duration::from_micros(micros)), "{said}");
        }
        for wrong in ["", "s", "-1", "1.5s", "7 weeks", "99999999999999999d"] {
            assert!(
                set(&mut settings, "lock_timeout", wrong).is_none(),
                "{wrong}"
            );
        }
        assert!(set(&mut settings, "lock_timeout", "0s").is_some());
        assert_eq!(settings.patience(), None);
    }
}
