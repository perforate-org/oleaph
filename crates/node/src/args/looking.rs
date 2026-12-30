//! Which of the logs of an app to look at, as the command line and the
//! console say it.

use std::time::Duration;

use oleaph_logs::{Condition, Level, Moment, Query, RequestId};
use oleaph_storage::AppName;

use crate::args::archival::moment::Moment as Written;
use crate::args::{Joining, Joins, Taken, UsageError, read};

/// How many calls are shown unless told.
const MOST: usize = 100;

/// Since when calls are asked for.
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
    app: AppName,
    wanted: Wanted,
    going: Going,
}

impl Looking {
    /// Reads the arguments after `logs`.
    pub(super) fn parse(mut args: impl Iterator<Item = String>) -> Result<Self, UsageError> {
        let app = args.next().ok_or(UsageError::Missing("logs <app>"))?;
        let app = read("logs", &app, |app| app.parse().ok())?;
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
            app,
            wanted,
            going,
        })
    }

    /// How the controller joins the cluster, and the space whose app it is.
    #[must_use]
    pub const fn joining(&self) -> &Joining {
        &self.joining
    }

    /// The app.
    #[must_use]
    pub const fn app(&self) -> &AppName {
        &self.app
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

#[cfg(test)]
mod tests {
    use oleaph_logs::{Level, Moment, Query};

    use super::{Going, Looking, MOST, Wanted};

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
        assert_eq!(looking.app().as_str(), "shop");
        assert_eq!(looking.joining().space().as_str(), "games");
        assert_eq!(looking.wanted().query(NOW), Query::last(3));
        assert_eq!(looking.wanted().most(), 3);
        assert_eq!(looking.going(), Going::On);
        assert_eq!(parse(&format!("shop {peer}")).unwrap().going(), Going::Once);
        for line in ["", "Shop", "shop", &format!("shop {peer} --loud")] {
            assert!(parse(line).is_err(), "{line}");
        }
    }
}
