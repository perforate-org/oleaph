//! Which of the logs of a space to look at, which of the statements that a space
//! was asked, and which of its changes, as the command line and the console say
//! it.

use std::fmt;
use std::str::FromStr;
use std::time::Duration;

use oleaph_logs::{Condition, Level, Moment, Owner, Place, Query, RequestId};
use oleaph_statements::Statements;
use oleaph_storage::AppName;

use crate::args::archival::moment::Moment as Written;
use crate::args::{Joining, Joins, Taken, UsageError, read};

/// How many calls are shown unless told.
const MOST: usize = 100;
/// How many statements are shown unless told.
const MOST_STATEMENTS: usize = 20;
/// How far back is looked unless told: a day.
const BACK: Since = Since::Ago(Duration::from_secs(86_400));

/// What logs something: something of a space, or a node.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
#[non_exhaustive]
pub enum Source {
    /// One of its apps, what its calls printed and came to.
    App(AppName),
    /// Its database, the statements that were slow or failed.
    Database,
    /// The node itself, what happened to it: only its operators may know.
    Node,
}

impl Source {
    /// What `owner` is to its space, or the node.
    pub(crate) fn of(owner: &Owner) -> Option<Self> {
        owner.name().parse().ok()
    }

    /// Whose logs it has, in `place`.
    pub(crate) fn owner(&self, place: Place) -> Option<Owner> {
        match self {
            Self::App(app) => Owner::new(place, app.as_str()),
            Self::Database => Some(Owner::database(place)),
            Self::Node => Some(Owner::node()),
        }
    }
}

/// The name of the app, [`Owner::DATABASE`] or [`Owner::NODE`].
impl fmt::Display for Source {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::App(app) => app.fmt(f),
            Self::Database => f.write_str(Owner::DATABASE),
            Self::Node => f.write_str(Owner::NODE),
        }
    }
}

impl FromStr for Source {
    type Err = <AppName as FromStr>::Err;

    fn from_str(name: &str) -> Result<Self, Self::Err> {
        match name {
            Owner::DATABASE => Ok(Self::Database),
            Owner::NODE => Ok(Self::Node),
            app => app.parse().map(Self::App),
        }
    }
}

/// Since when calls or statements are asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Since {
    /// So long before whoever asks does.
    Ago(Duration),
    At(Moment),
}

impl Since {
    /// What `text` writes: `90s`, `15m`, `2h` or `7d`, or a moment.
    fn read(text: &str) -> Option<Self> {
        if let Ok(at) = text.parse::<Written>() {
            return Some(Self::At(Moment::from_millis(at.deadline().millis())));
        }
        let units = [('s', 1), ('m', 60), ('h', 3600), ('d', 86_400)];
        let (unit, seconds) = units.into_iter().find(|(unit, _)| text.ends_with(*unit))?;
        let count: u64 = text.strip_suffix(unit)?.parse().ok()?;
        count
            .checked_mul(seconds)
            .map(|seconds| Self::Ago(Duration::from_secs(seconds)))
    }

    /// The moment it is for whoever asks at `now`.
    fn moment(self, now: Moment) -> Moment {
        match self {
            Self::Ago(ago) => now.before(u64::try_from(ago.as_millis()).unwrap_or(u64::MAX)),
            Self::At(at) => at,
        }
    }
}

/// Whether what comes later is shown too.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Going {
    /// What there is is shown.
    Once,
    /// What comes later is shown as it does.
    On,
}

/// Which calls and lines are asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Wanted {
    query: Query,
    since: Option<Since>,
}

impl Default for Wanted {
    fn default() -> Self {
        Self {
            query: Query::last(MOST),
            since: None,
        }
    }
}

impl Wanted {
    /// Those that `words` tell: options, and their values.
    #[must_use]
    pub fn parse(words: &[&str]) -> Option<Self> {
        let mut wanted = Self::default();
        let mut words = words.iter().map(|word| (*word).to_owned());
        while let Some(option) = words.next() {
            if wanted.take(&option, &mut words).ok()? == Taken::Other {
                return None;
            }
        }
        Some(wanted)
    }

    /// Those that `options` tell, each a name and its value.
    #[must_use]
    pub fn named(options: &[(String, String)]) -> Option<Self> {
        let words: Vec<String> = options
            .iter()
            .flat_map(|(name, value)| [format!("--{name}"), value.clone()])
            .collect();
        Self::parse(&words.iter().map(String::as_str).collect::<Vec<_>>())
    }

    /// Takes `arg`, with its value from `args`, if it is one of the options
    /// that tell.
    fn take(
        &mut self,
        arg: &str,
        args: &mut impl Iterator<Item = String>,
    ) -> Result<Taken, UsageError> {
        let mut value = |option| args.next().ok_or(UsageError::Missing(option));
        let query = self.query.clone();
        self.query = match arg {
            "--level" => query.from_level(read("--level", &value("--level")?, Level::named)?),
            "--request" => {
                let number = |text: &str| text.parse::<RequestId>().ok();
                query.of(read("--request", &value("--request")?, number)?)
            }
            "--where" => {
                let condition = |text: &str| text.parse::<Condition>().ok();
                query.whose(read("--where", &value("--where")?, condition)?)
            }
            "--text" => query.saying(value("--text")?),
            "--last" => {
                let most = read("--last", &value("--last")?, |text| text.parse().ok())?;
                query.up_to(most)
            }
            "--since" => {
                self.since = Some(read("--since", &value("--since")?, Since::read)?);
                query
            }
            _ => return Ok(Taken::Other),
        };
        Ok(Taken::Taken)
    }

    /// How many calls to show at first, the last ones.
    #[must_use]
    pub const fn most(&self) -> usize {
        self.query.most()
    }

    /// What to ask at `now`.
    #[must_use]
    pub fn query(&self, now: Moment) -> Query {
        let query = self.query.clone();
        match self.since {
            Some(since) => query.between(since.moment(now), Moment::from_millis(u64::MAX)),
            None => query,
        }
    }
}

/// Which logs a controller of a space looks at, and how it joins the space's
/// cluster.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Looking {
    joining: Joining,
    source: Source,
    wanted: Wanted,
    going: Going,
}

impl Looking {
    /// Reads the arguments after `logs`.
    pub(super) fn parse(mut args: impl Iterator<Item = String>) -> Result<Self, UsageError> {
        let source = args.next().ok_or(UsageError::Missing("logs <app>"))?;
        // Whoever controls a space sees nothing of the nodes.
        let of_space = |name: &str| name.parse().ok().filter(|of| *of != Source::Node);
        let source = read("logs", &source, of_space)?;
        let mut joins = Joins::default();
        let (mut wanted, mut going) = (Wanted::default(), Going::Once);
        while let Some(arg) = args.next() {
            if joins.take(&arg, &mut args)? == Taken::Taken
                || wanted.take(&arg, &mut args)? == Taken::Taken
            {
                continue;
            }
            match arg.as_str() {
                "--follow" => going = Going::On,
                _ => return Err(UsageError::Option(arg)),
            }
        }
        Ok(Self {
            joining: joins.joining()?,
            source,
            wanted,
            going,
        })
    }

    /// How the controller joins the cluster, and the space whose logs they are.
    #[must_use]
    pub const fn joining(&self) -> &Joining {
        &self.joining
    }

    /// What logged it.
    #[must_use]
    pub const fn source(&self) -> &Source {
        &self.source
    }

    /// Which of its calls and lines.
    #[must_use]
    pub const fn wanted(&self) -> &Wanted {
        &self.wanted
    }

    /// Whether what comes later is shown too.
    #[must_use]
    pub const fn going(&self) -> Going {
        self.going
    }
}

/// By what the statements are sorted, the most first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Order {
    /// How long all of them took together.
    Total,
    /// How often they were asked.
    Count,
    /// How long one took on average.
    Mean,
    /// How long the longest took.
    Longest,
    /// How often they were not answered.
    Failed,
}

impl Order {
    /// The one called `name`.
    fn named(name: &str) -> Option<Self> {
        match name {
            "total" => Some(Self::Total),
            "count" => Some(Self::Count),
            "mean" => Some(Self::Mean),
            "longest" => Some(Self::Longest),
            "failed" => Some(Self::Failed),
            _ => None,
        }
    }
}

/// Which statements are shown, and how.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Shown {
    since: Since,
    order: Order,
    most: usize,
}

impl Default for Shown {
    fn default() -> Self {
        Self {
            since: BACK,
            order: Order::Total,
            most: MOST_STATEMENTS,
        }
    }
}

impl Shown {
    /// Takes `arg`, with its value from `args`, if it is one of the options
    /// that tell.
    fn take(
        &mut self,
        arg: &str,
        args: &mut impl Iterator<Item = String>,
    ) -> Result<Taken, UsageError> {
        let mut value = |option| args.next().ok_or(UsageError::Missing(option));
        match arg {
            "--since" => self.since = read("--since", &value("--since")?, Since::read)?,
            "--by" => self.order = read("--by", &value("--by")?, Order::named)?,
            "--most" => {
                self.most = read("--most", &value("--most")?, |text| text.parse().ok())?;
            }
            _ => return Ok(Taken::Other),
        }
        Ok(Taken::Taken)
    }

    /// Since when, for whoever asks at `now`.
    #[must_use]
    pub fn since(&self, now: Moment) -> Moment {
        self.since.moment(now)
    }

    /// By what they are sorted.
    #[must_use]
    pub const fn order(&self) -> Order {
        self.order
    }

    /// How many are shown.
    #[must_use]
    pub const fn most(&self) -> usize {
        self.most
    }
}

/// What is asked of the statements of a space.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Asks {
    /// How often they were asked.
    Shown(Shown),
    /// That those which are noted are so with their values, for so long.
    Values(Duration),
}

impl Default for Asks {
    fn default() -> Self {
        Self::Shown(Shown::default())
    }
}

impl Asks {
    /// What `words` ask: options, and their values.
    #[must_use]
    pub fn parse(words: &[&str]) -> Option<Self> {
        let mut asks = Self::default();
        let mut words = words.iter().map(|word| (*word).to_owned());
        while let Some(option) = words.next() {
            if asks.take(&option, &mut words).ok()? == Taken::Other {
                return None;
            }
        }
        Some(asks)
    }

    /// Takes `arg`, with its value from `args`, if it is an option of what it
    /// asks: `--values` goes with no other.
    fn take(
        &mut self,
        arg: &str,
        args: &mut impl Iterator<Item = String>,
    ) -> Result<Taken, UsageError> {
        match self {
            Self::Shown(shown) if arg != "--values" => shown.take(arg, args),
            Self::Shown(shown) if *shown == Shown::default() => {
                let value = args.next().ok_or(UsageError::Missing("--values"))?;
                *self = Self::Values(read("--values", &value, lasting)?);
                Ok(Taken::Taken)
            }
            Self::Shown(_) | Self::Values(_) => Ok(Taken::Other),
        }
    }
}

/// How long `text` says that values are to be noted: `30m` or the like, at
/// most an hour, or `off`.
fn lasting(text: &str) -> Option<Duration> {
    match Since::read(text) {
        None if text == "off" => Some(Duration::ZERO),
        Some(Since::Ago(lasting)) if !lasting.is_zero() && lasting <= Statements::MOST_REVEALED => {
            Some(lasting)
        }
        _ => None,
    }
}

/// Which statements a controller of a space looks at, and how it joins the
/// space's cluster.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Counting {
    joining: Joining,
    asks: Asks,
}

impl Counting {
    /// Reads the arguments after `statements`.
    pub(in crate::args) fn parse(
        mut args: impl Iterator<Item = String>,
    ) -> Result<Self, UsageError> {
        let (mut joins, mut asks) = (Joins::default(), Asks::default());
        while let Some(arg) = args.next() {
            let taken = joins.take(&arg, &mut args)? == Taken::Taken
                || asks.take(&arg, &mut args)? == Taken::Taken;
            if !taken {
                return Err(UsageError::Option(arg));
            }
        }
        Ok(Self {
            joining: joins.joining()?,
            asks,
        })
    }

    /// How the controller joins the cluster, and the space.
    #[must_use]
    pub const fn joining(&self) -> &Joining {
        &self.joining
    }

    /// What it asks of the statements.
    #[must_use]
    pub const fn asks(&self) -> Asks {
        self.asks
    }
}

/// Where to begin with what a space changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Beginning {
    /// With all that it holds.
    All,
    /// With what changes from now on.
    Now,
    /// With what changed after this moment.
    After(Written),
}

impl Beginning {
    fn read(text: &str) -> Option<Self> {
        match text {
            "now" => Some(Self::Now),
            moment => moment.parse().ok().map(Self::After),
        }
    }
}

/// Whose changes are followed, and how whoever does joins the space's cluster.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tracing {
    joining: Joining,
    beginning: Beginning,
}

impl Tracing {
    /// Reads the arguments after `changes`.
    pub(in crate::args) fn parse(
        mut args: impl Iterator<Item = String>,
    ) -> Result<Self, UsageError> {
        let (mut joins, mut beginning) = (Joins::default(), Beginning::All);
        while let Some(arg) = args.next() {
            if joins.take(&arg, &mut args)? == Taken::Taken {
                continue;
            }
            match arg.as_str() {
                "--from" => {
                    let from = args.next().ok_or(UsageError::Missing("--from"))?;
                    beginning = read("--from", &from, Beginning::read)?;
                }
                _ => return Err(UsageError::Option(arg)),
            }
        }
        Ok(Self {
            joining: joins.joining()?,
            beginning,
        })
    }

    /// How it joins the cluster, and the space.
    #[must_use]
    pub const fn joining(&self) -> &Joining {
        &self.joining
    }

    /// Where it begins.
    #[must_use]
    pub const fn beginning(&self) -> Beginning {
        self.beginning
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use oleaph_logs::{Level, Moment, Place, Query};

    use super::{
        Asks, Beginning, Counting, Going, Looking, MOST, MOST_STATEMENTS, Order, Shown, Source,
        Tracing, Wanted,
    };

    const NOW: Moment = Moment::from_millis(1_798_000_000_000);

    fn asked(line: &str) -> Option<Query> {
        let words: Vec<&str> = line.split_whitespace().collect();
        Wanted::parse(&words).map(|wanted| wanted.query(NOW))
    }

    fn since(at: Moment) -> Query {
        Query::last(MOST).between(at, Moment::from_millis(u64::MAX))
    }

    #[test]
    fn options_tell_what_is_wanted() {
        assert_eq!(asked(""), Some(Query::last(MOST)));
        let number = "0197f3a0-0000-7000-8000-000000000001";
        let line = format!("--level warn --text paid --where user=5 --request {number} --last 7");
        let query = Query::last(7)
            .from_level(Level::Warn)
            .saying("paid".to_owned())
            .whose("user=5".parse().unwrap())
            .of(number.parse().unwrap());
        assert_eq!(asked(&line), Some(query));
        for (told, millis) in [("90s", 90_000), ("15m", 900_000), ("2h", 7_200_000)] {
            let wanted = asked(&format!("--since {told}"));
            assert_eq!(wanted, Some(since(NOW.before(millis))), "{told}");
        }
        assert_eq!(asked("--since 1d"), Some(since(NOW.before(86_400_000))));
        let at = since(Moment::from_millis(1_000));
        assert_eq!(asked("--since 1970-01-01T00:00:01Z"), Some(at));
    }

    #[test]
    fn options_with_names_tell_the_same() {
        let named = |name: &str, value: &str| {
            let options = [(name.to_owned(), value.to_owned())];
            Wanted::named(&options).map(|wanted| wanted.query(NOW))
        };
        assert_eq!(named("level", "warn"), asked("--level warn"));
        let dashed = Query::last(MOST).saying("--last 7".to_owned());
        assert_eq!(named("text", "--last 7"), Some(dashed));
        assert_eq!(named("loud", "1"), None);
        assert_eq!(Wanted::named(&[]), Some(Wanted::default()));
    }

    #[test]
    fn what_reads_as_nothing_is_refused() {
        for line in [
            "--loud",
            "--level loud",
            "--level",
            "--since soon",
            "--since h",
            "--since 99999999999999999999d",
            "--since 18446744073709551615d",
            "--where user",
            "--request 7",
            "--last many",
        ] {
            assert_eq!(asked(line), None, "{line}");
        }
    }

    #[test]
    fn a_command_names_the_app_and_the_cluster() {
        let parse = |line: &str| Looking::parse(line.split_whitespace().map(str::to_owned));
        let peer = "--dir d --charter c.txt --space games";
        let looking = parse(&format!("shop --follow {peer} --last 3")).unwrap();
        assert_eq!(looking.source(), &Source::App("shop".parse().unwrap()));
        let database = parse(&format!("@database {peer}")).unwrap();
        assert_eq!(database.source(), &Source::Database);
        assert_eq!(looking.joining().space().as_str(), "games");
        assert_eq!(looking.wanted().query(NOW), Query::last(3));
        assert_eq!(looking.wanted().most(), 3);
        assert_eq!(looking.going(), Going::On);
        assert_eq!(parse(&format!("shop {peer}")).unwrap().going(), Going::Once);
        for line in [
            "",
            "Shop",
            "shop",
            &format!("@node {peer}"),
            &format!("shop {peer} --loud"),
        ] {
            assert!(parse(line).is_err(), "{line}");
        }
    }

    #[test]
    fn a_source_has_logs_in_each_space() {
        let place = Place::Space(7);
        let sources = [
            ("shop", Some(&place)),
            ("@database", Some(&place)),
            ("@node", None),
        ];
        for (name, of) in sources {
            let source: Source = name.parse().unwrap();
            assert_eq!(source.to_string(), name);
            let owner = source.owner(place.clone()).unwrap();
            assert_eq!(owner.place(), of);
            assert_eq!(Source::of(&owner), Some(source));
        }
        assert!("@else".parse::<Source>().is_err());
    }

    fn asks(line: &str) -> Option<Asks> {
        Asks::parse(&line.split_whitespace().collect::<Vec<_>>())
    }

    fn shown(line: &str) -> Option<Shown> {
        match asks(line)? {
            Asks::Shown(shown) => Some(shown),
            Asks::Values(_) => None,
        }
    }

    #[test]
    fn values_are_asked_for_by_themselves_and_for_an_hour_at_most() {
        for (told, seconds) in [("90s", 90), ("30m", 1_800), ("1h", 3_600), ("off", 0)] {
            let values = Asks::Values(Duration::from_secs(seconds));
            assert_eq!(asks(&format!("--values {told}")), Some(values), "{told}");
        }
        for line in [
            "--values",
            "--values 0s",
            "--values 61m",
            "--values on",
            "--values 2026-12-28T00:00:00Z",
            "--values 5m --by count",
            "--by count --values 5m",
            "--values 5m --values 5m",
        ] {
            assert_eq!(asks(line), None, "{line}");
        }
    }

    #[test]
    fn options_tell_which_statements_are_shown() {
        let told = shown("").unwrap();
        assert_eq!((told.order(), told.most()), (Order::Total, MOST_STATEMENTS));
        assert_eq!(told.since(NOW), NOW.before(86_400_000));
        for (name, order) in [
            ("total", Order::Total),
            ("count", Order::Count),
            ("mean", Order::Mean),
            ("longest", Order::Longest),
            ("failed", Order::Failed),
        ] {
            let asked = shown(&format!("--by {name} --most 3 --since 2h")).unwrap();
            assert_eq!((asked.order(), asked.most()), (order, 3));
            assert_eq!(asked.since(NOW), NOW.before(7_200_000));
        }
        for line in [
            "--by",
            "--by name",
            "--most few",
            "--since soon",
            "--last 3",
        ] {
            assert_eq!(shown(line), None, "{line}");
        }
    }

    #[test]
    fn a_command_names_the_cluster_that_counted() {
        let parse = |line: &str| Counting::parse(line.split_whitespace().map(str::to_owned));
        let peer = "--dir d --charter c.txt --space games";
        let counting = parse(&format!("{peer} --by count")).unwrap();
        assert_eq!(counting.joining().space().as_str(), "games");
        assert_eq!(Some(counting.asks()), asks("--by count"));
        for line in ["", "games", &format!("{peer} --loud")] {
            assert!(parse(line).is_err(), "{line}");
        }
    }

    #[test]
    fn a_command_tells_where_to_begin_with_the_changes() {
        let parse = |line: &str| Tracing::parse(line.split_whitespace().map(str::to_owned));
        let peer = "--dir d --charter c.txt --space games";
        let beginning = |line: &str| parse(line).unwrap().beginning();
        let all = parse(peer).unwrap();
        assert_eq!(all.beginning(), Beginning::All);
        assert_eq!(all.joining().space().as_str(), "games");
        assert_eq!(beginning(&format!("{peer} --from now")), Beginning::Now);
        let moment = "1970-01-01T00:00:01.000000007Z";
        let after = Beginning::After(moment.parse().unwrap());
        assert_eq!(beginning(&format!("--from {moment} {peer}")), after);
        for line in [
            "",
            "games",
            &format!("{peer} --from"),
            &format!("{peer} --from soon"),
            &format!("{peer} --loud"),
        ] {
            assert!(parse(line).is_err(), "{line}");
        }
    }
}
