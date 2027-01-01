//! What a connection is set to.

use std::borrow::Cow;
use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::time::Duration;

use leaph_gql::spelling::IntervalStyle;
use leaph_gql::value::network::Network;
use leaph_gql::value::search::Language;
use leaph_gql_eval::postgres::SessionZone;
use leaph_sql::{Access, Setting, Term};
use oleaph_query::{INTERVALS, Path, USER, Value, ZONE, time};
use oleaph_system::{ACTIVITY, SETTINGS};

use super::portal::Turned;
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
    (
        Setting::Search.parameter().to_owned(),
        Value::Text(bare(name)),
    )
}

/// The language `name` without its schema.
fn bare(name: &str) -> String {
    let name = name.to_ascii_lowercase();
    let name = name.strip_prefix("pg_catalog.").unwrap_or(&name);
    name.to_owned()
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

/// What lasts no longer than a setting says, which is as long as it takes at first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Span {
    /// The wait for a lock.
    Lock,
    /// A statement.
    Statement,
    /// A transaction.
    Transaction,
    /// The wait for the next statement of a transaction.
    Within,
    /// The wait for the next one where there is no transaction.
    Idle,
}

impl Span {
    const fn setting(self) -> &'static str {
        match self {
            Self::Lock => "lock_timeout",
            Self::Statement => "statement_timeout",
            Self::Transaction => "transaction_timeout",
            Self::Within => "idle_in_transaction_session_timeout",
            Self::Idle => "idle_session_timeout",
        }
    }

    /// What is said of what lasts longer.
    pub(super) fn over(self) -> Refusal {
        let (state, said) = match self {
            Self::Lock => (State::NoLock, "canceling statement due to lock timeout"),
            Self::Statement => (
                State::Canceled,
                "canceling statement due to statement timeout",
            ),
            Self::Transaction => (
                State::LongTransaction,
                "terminating connection due to transaction timeout",
            ),
            Self::Within => (
                State::IdleTransaction,
                "terminating connection due to idle-in-transaction timeout",
            ),
            Self::Idle => (
                State::IdleSession,
                "terminating connection due to idle-session timeout",
            ),
        };
        let refusal = Refusal::new(state, said);
        match self {
            Self::Lock | Self::Statement => refusal,
            Self::Transaction | Self::Within | Self::Idle => refusal.fatal(),
        }
    }
}

/// The settings that say so.
const TIMES: [(&str, &str); 5] = [
    (Span::Lock.setting(), "0"),
    (Span::Statement.setting(), "0"),
    (Span::Transaction.setting(), "0"),
    (Span::Within.setting(), "0"),
    (Span::Idle.setting(), "0"),
];

/// Where names are looked for that do not say their schema.
const SEARCHED: (&str, &str) = ("search_path", "\"$user\", public");

/// The language in which a text is searched where none is said.
const LANGUAGE: (&str, &str) = ("default_text_search_config", "pg_catalog.english");

/// The other ones of `PostgreSQL` that a client may set there, which say how it is to
/// plan, to log and to look after its files: here they change nothing.
const FOREIGN: &str = "array_nulls backend_flush_after backslash_quote backtrace_functions \
    check_function_bodies client_connection_check_interval commit_delay commit_siblings \
    compute_query_id constraint_exclusion cpu_index_tuple_cost cpu_operator_cost \
    cpu_tuple_cost createrole_self_grant cursor_tuple_fraction deadlock_timeout \
    debug_discard_caches debug_parallel_query debug_pretty_print debug_print_parse \
    debug_print_plan debug_print_rewritten default_statistics_target default_tablespace \
    default_toast_compression default_transaction_deferrable dynamic_library_path \
    effective_cache_size effective_io_concurrency enable_async_append enable_bitmapscan \
    enable_distinct_reordering enable_gathermerge enable_group_by_reordering enable_hashagg \
    enable_hashjoin enable_incremental_sort enable_indexonlyscan enable_indexscan \
    enable_material enable_memoize enable_mergejoin enable_nestloop enable_parallel_append \
    enable_parallel_hash enable_partition_pruning enable_partitionwise_aggregate \
    enable_partitionwise_join enable_presorted_aggregate enable_self_join_elimination \
    enable_seqscan enable_sort enable_tidscan escape_string_warning event_triggers \
    exit_on_error extension_control_path file_copy_method from_collapse_limit geqo \
    geqo_effort geqo_generations geqo_pool_size geqo_seed geqo_selection_bias \
    geqo_threshold gin_fuzzy_search_limit gin_pending_list_limit hash_mem_multiplier \
    icu_validation_level io_combine_limit jit_above_cost jit_dump_bitcode jit_expressions \
    jit_inline_above_cost jit_optimize_above_cost jit_tuple_deforming join_collapse_limit \
    lc_messages lc_monetary lc_numeric lc_time lo_compat_privileges local_preload_libraries \
    log_duration log_error_verbosity log_executor_stats log_lock_failures log_lock_waits \
    log_min_duration_sample log_min_duration_statement log_min_error_statement \
    log_min_messages log_parameter_max_length log_parameter_max_length_on_error \
    log_parser_stats log_planner_stats log_replication_commands log_statement \
    log_statement_sample_rate log_statement_stats log_temp_files \
    log_transaction_sample_rate logical_decoding_work_mem maintenance_io_concurrency \
    maintenance_work_mem max_parallel_maintenance_workers max_parallel_workers \
    max_parallel_workers_per_gather max_stack_depth md5_password_warnings \
    min_parallel_index_scan_size min_parallel_table_scan_size parallel_leader_participation \
    parallel_setup_cost parallel_tuple_cost password_encryption plan_cache_mode \
    quote_all_identifiers random_page_cost recursive_worktable_factor \
    restrict_nonsystem_relation_kind scram_iterations seq_page_cost \
    session_preload_libraries session_replication_role \
    stats_fetch_consistency synchronize_seqscans synchronous_commit tcp_keepalives_count \
    tcp_keepalives_idle tcp_keepalives_interval tcp_user_timeout temp_buffers \
    temp_file_limit temp_tablespaces timezone_abbreviations trace_notify trace_sort \
    track_activities track_cost_delay_timing track_counts track_functions track_io_timing \
    track_wal_io_timing transaction_deferrable transaction_read_only \
    transform_null_equals update_process_title vacuum_buffer_usage_limit vacuum_cost_delay \
    vacuum_cost_limit vacuum_cost_page_dirty vacuum_cost_page_hit vacuum_cost_page_miss \
    vacuum_failsafe_age vacuum_freeze_min_age vacuum_freeze_table_age \
    vacuum_max_eager_freeze_failure_rate vacuum_multixact_failsafe_age \
    vacuum_multixact_freeze_min_age vacuum_multixact_freeze_table_age vacuum_truncate \
    wal_compression wal_init_zero wal_recycle wal_sender_timeout wal_skip_threshold \
    work_mem xmlbinary xmloption";

/// What settings are set to, by their names in lower case.
type Values = BTreeMap<String, String>;

/// What the settings of a connection are, and will be.
#[derive(Debug, Clone, Default)]
struct Course {
    /// Now.
    now: Values,
    /// Once the transaction is done.
    then: Values,
}

impl Course {
    /// These, after they were `was`: a setting that a client named itself stays one.
    fn after(mut self, was: &Self) -> Self {
        let own = was.now.keys().filter(|name| name.contains('.'));
        for name in own {
            let _now = self.now.entry(name.clone()).or_default();
            let _then = self.then.entry(name.clone()).or_default();
        }
        self
    }
}

/// The settings of a connection.
#[derive(Debug, Default)]
pub(super) struct Settings {
    /// What the client asked for as it connected, which is what it goes back to.
    first: Values,
    course: Course,
    /// What the transaction found set, and what each savepoint after which something
    /// was set did, by how many of them there were.
    found: Vec<(usize, Course)>,
    /// What the client was told last that it is told of.
    told: BTreeMap<&'static str, String>,
    /// The zone that its clocks are set to, and how it has intervals written;
    /// `None` when that is UTC, by whatever name, and as they are at first.
    zone: Option<SessionZone>,
}

impl Settings {
    /// Takes what the client asked for as it connected, and returns what there is to
    /// say of that.
    pub(super) fn begin(&mut self, asked: Vec<(String, String)>) -> Vec<Refusal> {
        let mut notes = Vec::new();
        for (name, value) in asked {
            match self.set(&name, Some(value), (Term::Connection, 0)) {
                Ok(note) => notes.extend(note),
                Err(refusal) => notes.push(refusal.into_warning()),
            }
        }
        self.turn(Turned::Done);
        self.first.clone_from(&self.course.now);
        notes
    }

    /// Those that a client is told of, where they are not what it was told last.
    pub(super) fn news(&mut self) -> Vec<(&'static str, String)> {
        let set = &self.course.now;
        let now = TOLD.into_iter().chain([(APPLICATION, "")]);
        let now = now.map(|(name, first)| {
            let value = set.get(&name.to_ascii_lowercase());
            (name, value.map_or(first, String::as_str))
        });
        let told = &self.told;
        let news = now.filter(|(name, value)| told.get(name).is_none_or(|told| told != value));
        let news: Vec<_> = news.map(|(name, value)| (name, value.to_owned())).collect();
        self.told.extend(news.iter().cloned());
        news
    }

    /// All of them, as a statement is told that asks about them.
    pub(super) fn all(&self) -> Value {
        let fixed = TOLD.into_iter().chain(ASKED);
        let first = fixed
            .chain(IDLE.map(|name| (name, "")))
            .chain(TIMES)
            .chain([SEARCHED, LANGUAGE]);
        let mut all: BTreeMap<_, _> = first
            .map(|(name, value)| (name.to_ascii_lowercase(), value))
            .collect();
        let set = self.course.now.iter();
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
        if let Some(value) = self.course.now.get(&name.to_ascii_lowercase()) {
            return Ok(value);
        }
        let mut fixed = TOLD
            .iter()
            .chain(&ASKED)
            .chain(&TIMES)
            .chain([&SEARCHED, &LANGUAGE]);
        let fixed = fixed.find(|(known, _)| is_called(known));
        if let Some((_, value)) = fixed {
            return Ok(value);
        }
        if IDLE.iter().any(|known| is_called(known)) {
            return Ok("");
        }
        Err(unknown(name))
    }

    /// Sets `name` to `value`, or back to what it is at first, for `term`, where the
    /// transaction has so many `saves`, and returns what there is to say of that.
    ///
    /// # Errors
    ///
    /// When there is no such setting, or it is never that.
    pub(super) fn set(
        &mut self,
        name: &str,
        value: Option<String>,
        (term, saves): (Term, usize),
    ) -> Result<Option<Refusal>, Refusal> {
        let name = name.to_ascii_lowercase();
        let (value, note) = if let Some(value) = value {
            let (value, note) = read(&name, value)?;
            (Some(value), note)
        } else {
            known(&name)?;
            // One of its own is there once it is named.
            let own = name.contains('.').then(String::new);
            (self.first.get(&name).cloned().or(own), None)
        };
        self.save(saves);
        let Course { now, then } = &mut self.course;
        let then = (term != Term::Transaction).then_some(then);
        for values in [Some(now), then].into_iter().flatten() {
            let _was = match &value {
                Some(value) => values.insert(name.clone(), value.clone()),
                None => values.remove(&name),
            };
        }
        self.settle();
        Ok(note)
    }

    /// Keeps what is set, where the transaction has so many `saves`, unless what was
    /// so since the last of them is kept.
    fn save(&mut self, saves: usize) {
        if self.found.last().is_none_or(|(at, _)| *at < saves) {
            self.found.push((saves, self.course.clone()));
        }
    }

    /// Sets everything as it is to be once a transaction `turned` so.
    pub(super) fn turn(&mut self, turned: Turned) {
        let course = match turned {
            Turned::Done => {
                self.found.clear();
                let then = self.course.then.clone();
                Some(Course {
                    now: then.clone(),
                    then,
                })
            }
            Turned::Lost => self.back(0),
            Turned::Back(saves) => self.back(saves),
            Turned::Joined(saves) => {
                let joined = self.found.partition_point(|(at, _)| *at < saves);
                self.found.truncate(joined.saturating_add(1));
                if let Some((at, _)) = self.found.get_mut(joined) {
                    *at = saves;
                }
                None
            }
        };
        if let Some(course) = course {
            self.course = course.after(&self.course);
            self.settle();
        }
    }

    /// What was set before anything was with so many `saves`, or more, if anything was.
    fn back(&mut self, saves: usize) -> Option<Course> {
        let since = self.found.partition_point(|(at, _)| *at < saves);
        let (_, found) = self.found.drain(since..).next()?;
        Some(found)
    }

    /// Has the zone be what is set.
    fn settle(&mut self) {
        let said = |name| self.course.now.get(name).map(String::as_str);
        let zone = said(CLOCKS).and_then(SessionZone::named);
        let style = said(STYLE).and_then(IntervalStyle::named);
        let zone = zone.unwrap_or_default().writing(style.unwrap_or_default());
        self.zone = Some(zone).filter(|zone| !zone.is_usual());
    }

    /// Sets everything back to what it is at first, where the transaction has so many
    /// `saves`.
    pub(super) fn reset(&mut self, saves: usize) {
        self.save(saves);
        let first = Course {
            now: self.first.clone(),
            then: self.first.clone(),
        };
        self.course = first.after(&self.course);
        self.settle();
    }

    /// The zone that its clocks are set to, and how it has intervals written,
    /// unless that is UTC and as they are at first.
    pub(super) const fn zone(&self) -> Option<&SessionZone> {
        self.zone.as_ref()
    }

    /// How long `span` may last, unless that is as long as it takes.
    pub(super) fn most(&self, span: Span) -> Option<Duration> {
        let set = millis(self.course.now.get(span.setting())?).ok()?;
        (set > 0).then(|| Duration::from_millis(set.into()))
    }

    /// Where names are looked for that do not say their schema.
    pub(super) fn path(&self) -> Path {
        let set = self.course.now.get(SEARCHED.0);
        Path::of(set.map_or(SEARCHED.1, String::as_str))
    }

    /// `parameters`, and the zone and the schema that a statement is to go by.
    pub(super) fn placed<'p>(
        &self,
        parameters: Cow<'p, BTreeMap<String, Value>>,
    ) -> Cow<'p, BTreeMap<String, Value>> {
        let path = self.course.now.get(SEARCHED.0);
        let searched_in = self.course.now.get(LANGUAGE.0);
        if self.zone.is_none() && path.is_none() && searched_in.is_none() {
            return parameters;
        }
        let mut placed = parameters.into_owned();
        if let Some(zone) = &self.zone {
            let zone = Value::Text(zone.name().to_owned());
            let _own = placed.insert(ZONE.to_owned(), zone);
        }
        if let Some(style) = self.course.now.get(STYLE) {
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
        let is_read_only = self
            .course
            .now
            .get(READ_ONLY)
            .is_some_and(|value| value == ON);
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

/// Nothing, if there is a setting called `name`, in lower case, or a client may name
/// one of its own so.
///
/// # Errors
///
/// It may not.
fn known(name: &str) -> Result<(), Refusal> {
    let is_known = |(known, _): &(&str, &str)| known.eq_ignore_ascii_case(name);
    let mut valued = TOLD
        .iter()
        .chain(&ASKED)
        .chain(&TIMES)
        .chain([&SEARCHED, &LANGUAGE]);
    if valued.any(is_known) || IDLE.contains(&name) || is_foreign(name) {
        return Ok(());
    }
    if !name.contains('.') {
        return Err(unknown(name));
    }
    if name.split('.').all(is_plain) {
        return Ok(());
    }
    let said = format!("invalid configuration parameter name \"{name}\"");
    let why = "Custom parameter names must be two or more simple identifiers separated by dots.";
    Err(Refusal::new(State::BadName, said).because(why.to_owned()))
}

fn is_foreign(name: &str) -> bool {
    FOREIGN.split_ascii_whitespace().any(|known| known == name)
}

/// Whether `part` is a name that needs no quotes.
fn is_plain(part: &str) -> bool {
    let is_letter =
        |letter: char| letter == '_' || letter.is_ascii_alphabetic() || !letter.is_ascii();
    part.starts_with(is_letter)
        && part
            .chars()
            .all(|letter| is_letter(letter) || letter == '$' || letter.is_ascii_digit())
}

/// That there is no setting called `name`.
fn unknown(name: &str) -> Refusal {
    let said = format!("unrecognized configuration parameter \"{name}\"");
    Refusal::new(State::NoSetting, said)
}

/// What `name`, in lower case, is set to where it is to be `value`, and what there is to
/// say of that.
///
/// # Errors
///
/// When there is no such setting, or it is never that.
fn read(name: &str, value: String) -> Result<(String, Option<Refusal>), Refusal> {
    known(name)?;
    let wrong = |called: &str| {
        let said = format!("invalid value for parameter \"{called}\": \"{value}\"");
        Refusal::new(State::BadSetting, said)
    };
    let set = match name {
        READ_ONLY => {
            let only = [ON, OFF]
                .into_iter()
                .find(|only| is_same(name, &value, only));
            let said = || format!("{READ_ONLY} is {ON} or {OFF}");
            let only = only.ok_or_else(|| Refusal::new(State::BadSetting, said()))?;
            only.to_owned()
        }
        CLOCKS => {
            let zone = SessionZone::named(&value).ok_or_else(|| wrong(TIME_ZONE))?;
            zone.name().to_owned()
        }
        STYLE => {
            let style = IntervalStyle::named(&value).ok_or_else(|| wrong(INTERVAL_STYLE))?;
            style.name().to_owned()
        }
        _ if TIMES.iter().any(|(known, _)| *known == name) => {
            let millis = millis(&value).map_err(|why| why.told(name, &value))?;
            lasting(millis)
        }
        _ if name == LANGUAGE.0 => {
            let called = bare(&value);
            let _language = Language::named(&called).ok_or_else(|| wrong(name))?;
            format!("pg_catalog.{called}")
        }
        _ => return fixed(name, value),
    };
    Ok((set, None))
}

/// The same of a setting that is always what it is, or changes nothing.
fn fixed(name: &str, value: String) -> Result<(String, Option<Refusal>), Refusal> {
    let mut fixed = TOLD.iter().chain(&ASKED);
    let Some((called, only)) = fixed.find(|(known, _)| known.eq_ignore_ascii_case(name)) else {
        let note = is_foreign(name).then(|| format!("setting {name} changes nothing"));
        return Ok((value, note.map(Refusal::notice)));
    };
    if is_same(name, &value, only) {
        return Ok(((*only).to_owned(), None));
    }
    let said = format!("{called} is always {only}");
    // What is compiled is as fast as it is.
    if name == "jit" {
        Ok(((*only).to_owned(), Some(Refusal::notice(said))))
    } else {
        Err(Refusal::new(State::BadSetting, said))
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

const BILLION: u128 = 1_000_000_000;

/// What a length of time may be told in, each with its milliseconds, or how many
/// there are in one.
const UNITS: [(&str, u128, u128); 6] = [
    ("us", 1, 1_000),
    ("ms", 1, 1),
    ("s", 1_000, 1),
    ("min", 60_000, 1),
    ("h", 3_600_000, 1),
    ("d", 86_400_000, 1),
];

/// Why something is not how long a setting may last.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Unlasting {
    /// It is no number.
    Number,
    /// It is of no such unit.
    Unit,
    /// It is more than there may be.
    Long,
    /// It is as many milliseconds less than nothing.
    Negative(u32),
}

impl Unlasting {
    /// That `value` is not for the setting `name`.
    fn told(self, name: &str, value: &str) -> Refusal {
        let wrong = || {
            let said = format!("invalid value for parameter \"{name}\": \"{value}\"");
            Refusal::new(State::BadSetting, said)
        };
        let units = r#"Valid units for this parameter are "us", "ms", "s", "min", "h", and "d"."#;
        match self {
            Self::Number => wrong(),
            Self::Unit => wrong().hinting(units),
            Self::Long => wrong().hinting("Value exceeds integer range."),
            Self::Negative(millis) => {
                let most = i32::MAX;
                let said = format!(
                    "-{millis} ms is outside the valid range for parameter \"{name}\" \
                     (0 ms .. {most} ms)"
                );
                Refusal::new(State::BadSetting, said)
            }
        }
    }
}

/// How many milliseconds `text` says, a number of them or of the unit after it.
fn millis(text: &str) -> Result<u32, Unlasting> {
    let text = text.trim();
    let negative = text.strip_prefix('-');
    let text = negative.unwrap_or(text);
    let end = text.find(|letter: char| !letter.is_ascii_digit() && letter != '.');
    let (number, unit) = text
        .split_at_checked(end.unwrap_or(text.len()))
        .unwrap_or((text, ""));
    let (whole, part) = number.split_once('.').unwrap_or((number, ""));
    if (whole.is_empty() && part.is_empty()) || part.contains('.') {
        return Err(Unlasting::Number);
    }
    let unit = match unit.trim() {
        "" => "ms",
        unit => unit,
    };
    let unit = UNITS.iter().find(|(known, ..)| *known == unit);
    let &(_, each, parts) = unit.ok_or(Unlasting::Unit)?;
    let rounded = || {
        // What a billionth part of a unit adds to is never seen.
        let digits = format!("{whole}{part:0<9.9}").parse::<u128>().ok()?;
        let (told, per) = (digits.checked_mul(each)?, parts.checked_mul(BILLION)?);
        let (down, rest) = (told.checked_div(per)?, told.checked_rem(per)?);
        let is_up = match rest.saturating_mul(2).cmp(&per) {
            Ordering::Less => 0,
            // Halves go to the even one.
            Ordering::Equal => down.checked_rem(2)?,
            Ordering::Greater => 1,
        };
        i32::try_from(down.checked_add(is_up)?).ok()
    };
    match (rounded().ok_or(Unlasting::Long)?.unsigned_abs(), negative) {
        (less, Some(_)) if less > 0 => Err(Unlasting::Negative(less)),
        (all, _) => Ok(all),
    }
}

/// So many milliseconds in the largest unit that tells them in a whole number.
fn lasting(millis: u32) -> String {
    let mut units = UNITS.iter().rev();
    let told = units.find_map(|(unit, each, _)| {
        let each = u32::try_from(*each).ok()?;
        let count = millis.checked_div(each)?;
        (count > 0 && millis.is_multiple_of(each)).then(|| format!("{count}{unit}"))
    });
    told.unwrap_or_else(|| "0".to_owned())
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

    use leaph_sql::{Access, Term};
    use oleaph_query::{INTERVALS, Value, ZONE};

    use super::{Settings, Span, Turned, Unlasting, lasting, millis};
    use crate::refusal::{Refusal, State};

    /// What is said of `name` being set to `value` for good.
    fn set(settings: &mut Settings, name: &str, value: &str) -> Result<Option<Refusal>, Refusal> {
        let set = settings.set(name, Some(value.to_owned()), (Term::Connection, 0));
        settings.turn(Turned::Done);
        set
    }

    /// Sets `name` back to what it is at first.
    fn unset(settings: &mut Settings, name: &str) {
        assert_eq!(settings.set(name, None, (Term::Connection, 0)), Ok(None));
        settings.turn(Turned::Done);
    }

    /// What a client is told of now that it was not before.
    fn news(settings: &mut Settings) -> Vec<String> {
        let news = settings.news().into_iter();
        news.map(|(name, value)| format!("{name}={value}"))
            .collect()
    }

    #[test]
    fn a_length_of_time_is_told_in_its_largest_unit() {
        for (text, told) in [
            ("0", "0"),
            ("5000", "5s"),
            ("1.5s", "1500ms"),
            ("1.0005", "1ms"),
            ("499us", "0"),
            ("500us", "0"),
            ("501us", "1ms"),
            ("1500us", "2ms"),
            ("2500us", "2ms"),
            ("120s", "2min"),
            (" 90  min ", "90min"),
            ("60min", "1h"),
            ("48h", "2d"),
            (".5s", "500ms"),
            ("-0.3", "0"),
            ("2147483647", "2147483647ms"),
        ] {
            assert_eq!(millis(text).map(lasting).as_deref(), Ok(told), "{text}");
        }
        for (text, why) in [
            ("", Unlasting::Number),
            ("soon", Unlasting::Number),
            (".", Unlasting::Number),
            ("1.2.3", Unlasting::Number),
            ("3 parsecs", Unlasting::Unit),
            ("5 S", Unlasting::Unit),
            ("2147483648", Unlasting::Long),
            ("3000000s", Unlasting::Long),
            ("99999999999999999999999999999999999999", Unlasting::Long),
            ("-5s", Unlasting::Negative(5000)),
        ] {
            assert_eq!(millis(text), Err(why), "{text}");
        }
        let said = Unlasting::Negative(1).told("lock_timeout", "-1");
        let range = "-1 ms is outside the valid range for parameter \"lock_timeout\" \
                     (0 ms .. 2147483647 ms)";
        assert_eq!(said, Refusal::new(State::BadSetting, range));
    }

    #[test]
    fn what_is_set_is_shown() {
        let mut settings = Settings::default();
        assert_eq!(news(&mut settings).len(), 12);
        assert_eq!(settings.get("application_name"), Ok(""));
        assert_eq!(set(&mut settings, "Application_Name", "psql"), Ok(None));
        assert_eq!(settings.get("application_name"), Ok("psql"));
        assert_eq!(news(&mut settings), ["application_name=psql"]);
        assert_eq!(set(&mut settings, "search_path", "public"), Ok(None));
        assert_eq!(settings.get("search_path"), Ok("public"));
        assert!(news(&mut settings).is_empty());
        unset(&mut settings, "application_name");
        assert_eq!(news(&mut settings), ["application_name="]);
        assert_eq!(settings.get("application_name"), Ok(""));
        settings.reset(0);
        assert_eq!(settings.get("search_path"), Ok("\"$user\", public"));
        // It may be nowhere.
        assert_eq!(set(&mut settings, "search_path", ""), Ok(None));
        assert_eq!(settings.get("search_path"), Ok(""));
        assert!(settings.get("nothing").is_err());
    }

    #[test]
    fn what_a_client_asks_for_as_it_connects_is_what_it_goes_back_to() {
        let mut settings = Settings::default();
        let asked = [
            ("TimeZone", "Asia/Tokyo"),
            ("nope", "1"),
            ("app.user", "me"),
            ("work_mem", "4MB"),
        ];
        let asked = asked.map(|(name, value)| (name.to_owned(), value.to_owned()));
        assert_eq!(settings.begin(asked.into()).len(), 2);
        assert!(news(&mut settings).contains(&"TimeZone=Asia/Tokyo".to_owned()));
        assert_eq!(set(&mut settings, "timezone", "UTC"), Ok(None));
        assert_eq!(settings.zone(), None);
        assert_eq!(news(&mut settings), ["TimeZone=UTC"]);
        unset(&mut settings, "timezone");
        assert_eq!(settings.get("timezone"), Ok("Asia/Tokyo"));
        for name in ["timezone", "app.user", "app.other"] {
            let _utc = set(&mut settings, name, "UTC");
        }
        settings.reset(0);
        assert_eq!(settings.get("timezone"), Ok("Asia/Tokyo"));
        assert!(settings.zone().is_some());
        assert_eq!(settings.get("app.user"), Ok("me"));
        assert_eq!(settings.get("app.other"), Ok(""));
    }

    #[test]
    fn only_what_there_is_is_set_and_what_a_client_names_itself() {
        let mut settings = Settings::default();
        for (name, code) in [
            ("nope", "42704"),
            ("a b", "42704"),
            ("shared_buffers", "42704"),
            ("a.b c", "42602"),
            ("a.1", "42602"),
            (".a", "42602"),
            ("a.", "42602"),
        ] {
            for value in [Some("1".to_owned()), None] {
                let refused = settings.set(name, value, (Term::Connection, 0));
                assert_eq!(refused.unwrap_err().code(), code, "{name}");
            }
        }
        for name in ["a.b", "A.b$1._c", "ä.é"] {
            assert_eq!(set(&mut settings, name, "1"), Ok(None), "{name}");
            assert_eq!(settings.get(name), Ok("1"));
            unset(&mut settings, name);
            assert_eq!(settings.get(name), Ok(""));
        }
        for name in ["work_mem", "array_nulls", "xmloption"] {
            assert!(matches!(set(&mut settings, name, "5"), Ok(Some(_))));
            assert_eq!(settings.get(name), Ok("5"));
            unset(&mut settings, name);
            assert!(settings.get(name).is_err());
        }
    }

    /// Sets `x.y` to `value`, for `term`, after so many `saves`.
    fn within(settings: &mut Settings, value: &str, at: (Term, usize)) {
        let set = settings.set("x.y", Some(value.to_owned()), at);
        assert_eq!(set, Ok(None));
    }

    #[test]
    fn what_a_transaction_sets_goes_as_it_does() {
        let (all, one) = (Term::Connection, Term::Transaction);
        let mut settings = Settings::default();
        within(&mut settings, "1", (one, 0));
        assert_eq!(settings.get("x.y"), Ok("1"));
        settings.turn(Turned::Done);
        assert_eq!(settings.get("x.y"), Ok(""));
        within(&mut settings, "1", (all, 0));
        within(&mut settings, "2", (one, 0));
        assert_eq!(settings.get("x.y"), Ok("2"));
        settings.turn(Turned::Done);
        assert_eq!(settings.get("x.y"), Ok("1"));
        within(&mut settings, "2", (all, 0));
        within(&mut settings, "3", (one, 1));
        settings.reset(2);
        settings.turn(Turned::Lost);
        assert_eq!(settings.get("x.y"), Ok("1"));
        // It is over: nothing is left to go back to.
        settings.turn(Turned::Lost);
        assert_eq!(settings.get("x.y"), Ok("1"));
    }

    #[test]
    fn what_was_set_since_a_savepoint_goes_with_it() {
        let all = Term::Connection;
        let mut settings = Settings::default();
        for (saves, value) in [(0, "0"), (1, "1"), (2, "2"), (2, "two"), (3, "3")] {
            within(&mut settings, value, (all, saves));
        }
        settings.turn(Turned::Back(3));
        assert_eq!(settings.get("x.y"), Ok("two"));
        within(&mut settings, "3", (all, 3));
        // What the third found goes with the second now.
        settings.turn(Turned::Joined(2));
        assert_eq!(settings.get("x.y"), Ok("3"));
        settings.turn(Turned::Back(2));
        assert_eq!(settings.get("x.y"), Ok("1"));
        settings.turn(Turned::Back(2));
        assert_eq!(settings.get("x.y"), Ok("1"));
        // Nothing was set between the two.
        within(&mut settings, "3", (all, 3));
        settings.turn(Turned::Joined(2));
        within(&mut settings, "4", (all, 2));
        settings.turn(Turned::Back(2));
        assert_eq!(settings.get("x.y"), Ok("1"));
        settings.turn(Turned::Done);
        assert_eq!(settings.get("x.y"), Ok("1"));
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
            assert_eq!(set(&mut settings, name, value), Ok(None), "{name}");
        }
        for (name, value) in [
            ("client_encoding", "LATIN1"),
            ("datestyle", "German"),
            ("standard_conforming_strings", "off"),
            ("server_version", "9"),
        ] {
            assert!(set(&mut settings, name, value).is_err(), "{name}");
        }
        assert!(matches!(set(&mut settings, "jit", "on"), Ok(Some(_))));
        assert_eq!(settings.get("jit"), Ok("off"));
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
            assert_eq!(set(&mut settings, "TIMEZONE", spelt), Ok(None));
            assert_eq!(settings.get("timezone"), Ok(name));
            assert_eq!(placed(&settings), Some(Value::Text(name.to_owned())));
        }
        assert!(set(&mut settings, "timezone", "Mars/One").is_err());
        assert_eq!(settings.get("timezone"), Ok("<-03>+03"));
        assert_eq!(set(&mut settings, "timezone", "Etc/UTC"), Ok(None));
        assert_eq!(placed(&settings), None);
        let _tokyo = set(&mut settings, "timezone", "Asia/Tokyo");
        unset(&mut settings, "TimeZone");
        assert_eq!(placed(&settings), None);
        let _again = set(&mut settings, "timezone", "Asia/Tokyo");
        settings.reset(0);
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
        let set_now = set(&mut settings, "INTERVALSTYLE", "ISO_8601");
        assert_eq!(set_now, Ok(None));
        assert_eq!(settings.get("intervalstyle"), Ok("iso_8601"));
        assert_eq!(placed(&settings), ["UTC", "iso_8601"]);
        assert!(set(&mut settings, "intervalstyle", "iso").is_err());
        let _tokyo = set(&mut settings, "timezone", "Asia/Tokyo");
        assert_eq!(placed(&settings), ["Asia/Tokyo", "iso_8601"]);
        unset(&mut settings, "timezone");
        assert_eq!(placed(&settings), ["UTC", "iso_8601"]);
        let _again = set(&mut settings, "timezone", "Asia/Tokyo");
        unset(&mut settings, "intervalstyle");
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
        assert_eq!(set(&mut settings, name, on), Ok(None));
        assert_eq!(settings.access(Access::Unsaid), Access::ReadOnly);
        assert_eq!(settings.access(Access::ReadWrite), Access::ReadWrite);
        assert!(news(&mut settings).contains(&format!("{name}=on")));
        let (_, off) = Settings::of_access(Access::ReadWrite).unwrap();
        for value in [off, "0", "False"] {
            assert_eq!(set(&mut settings, name, value), Ok(None), "{value}");
        }
        assert_eq!(settings.access(Access::Unsaid), Access::Unsaid);
        assert!(set(&mut settings, name, "maybe").is_err());
        let _on = set(&mut settings, name, "yes");
        unset(&mut settings, name);
        assert_eq!(settings.get(name), Ok("off"));
    }

    #[test]
    fn a_lock_is_waited_for_as_long_as_is_set() {
        let mut settings = Settings::default();
        assert_eq!(settings.most(Span::Lock), None);
        for (said, micros) in [
            ("7us", 0),
            ("1.5s", 1_500_000),
            ("7", 7_000),
            (" 7 ms ", 7_000),
            ("7s", 7_000_000),
            ("7min", 420_000_000),
            ("2h", 7_200_000_000),
            ("2d", 172_800_000_000),
        ] {
            assert!(set(&mut settings, "Lock_Timeout", said).is_ok(), "{said}");
            let patience = settings.most(Span::Lock);
            let length = Duration::from_micros(micros);
            let waited = (!length.is_zero()).then_some(length);
            assert_eq!(patience, waited, "{said}");
        }
        for wrong in ["", "s", "-1", "7 weeks", "99999999999999999d"] {
            assert!(
                set(&mut settings, "lock_timeout", wrong).is_err(),
                "{wrong}"
            );
        }
        assert!(set(&mut settings, "lock_timeout", "0s").is_ok());
        assert_eq!(settings.most(Span::Lock), None);
        assert_eq!(settings.most(Span::Statement), None);
        assert_eq!(set(&mut settings, "statement_timeout", "3s"), Ok(None));
        assert_eq!(settings.most(Span::Statement), Some(Duration::from_secs(3)));
        assert_eq!(settings.most(Span::Lock), None);
        assert!(set(&mut settings, "statement_timeout", "soon").is_err());
    }
}
