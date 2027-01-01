//! What to change of the apps a space installs, as a line of the
//! console or a command line names it.

use std::io;
use std::path::PathBuf;
use std::time::{Duration, SystemTime};

use oleaph_data::Format;
use oleaph_jobs::PublisherId;
use oleaph_meta::{Enrolling, Enrolment};
use oleaph_rollout::{Pace, Plan};
use oleaph_storage::{
    AppName, BadConfig, Bodies, Config, Daemons, Deadline, Destinations, Edition, Editions, Fuel,
    Grants, Heap, Install, Limits, Pause, Pauses, Pausing, ReadFuel, Reads, Recording, Requests,
    Role, Searchable, SignIns, Sizes, Writers,
};

use super::doors::passing::length;

/// The longest that something is paused for, unless it is said again.
const LONGEST: Duration = Duration::from_secs(30 * 24 * 60 * 60);

/// What to install could not be told from what an installation says.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Untold {
    /// The file of an app's body could not be read.
    #[error("{}: {error}", .file.display())]
    Unread {
        /// The file.
        file: PathBuf,
        /// Why it could not.
        #[source]
        error: io::Error,
    },
    /// The file holds more than the setup of an app is told.
    #[error("{}: {error}", .file.display())]
    Long {
        /// The file.
        file: PathBuf,
        /// What is wrong with it.
        #[source]
        error: BadConfig,
    },
    /// The app was to be installed for the first time, and its setup failed.
    #[error("{0} is not installed, since its setup failed: {1}")]
    Unstarted(AppName, String),
    /// The app was installed for the first time, and is not set up yet.
    #[error(
        "{0} is installed, and not set up yet: it takes no calls until the shard of its first key \
         has a leader that sets it up, and `apps` on the console tells"
    )]
    Unbegun(AppName),
    /// The shards do not run the live version of the app yet.
    #[error(
        "the live version of {0} is still being put in place, so nothing tells which Go it was \
         built with. Try again, or say --older-go"
    )]
    Unswitched(AppName),
    /// The space has not installed the app.
    #[error("{0} is not installed")]
    Uninstalled(AppName),
    /// The space keeps no such version of the app.
    #[error("no version {1} of {0} is kept")]
    Unkept(AppName, Edition),
    /// The app ran no other version before, or none that is still kept.
    #[error("no version of {0} from before the one it runs is kept")]
    Unprecedented(AppName),
}

/// What to install in a space.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Installation {
    /// The app of this name, as the Wasm component this file holds.
    App(AppName, PathBuf),
    /// The same, also when that cannot write this format, which the app wrote
    /// until now: none of before could run again.
    Leaving(AppName, PathBuf, Format),
    /// The Wasm component this file holds, kept beside the version the app
    /// of this name runs, to be tried.
    Trial(AppName, PathBuf),
    /// What the setup of the app of this name is told: what this file holds,
    /// or nothing.
    Config(AppName, Option<PathBuf>),
    /// The app of this name, as this version of it that is kept.
    Switch(AppName, Edition),
    /// The app of this name, as the version it ran before.
    Rollback(AppName),
    /// No app of this name any more.
    Removal(AppName),
    /// Who may write the space.
    Writers(Writers),
    /// The fuel a call in the space may burn, if it may write.
    Fuel(Fuel),
    /// The fuel a call in the space that only reads may burn.
    ReadFuel(ReadFuel),
    /// How much memory the call of an app in the space may hold.
    Heap(Heap),
    /// How large the bodies of requests to the space's apps, and of
    /// their responses, may be.
    Bodies(Bodies),
    /// Where the space's apps may call out to.
    Destinations(Destinations),
    /// The daemons of other spaces that may call the space's apps.
    Daemons(Daemons),
    /// The apps whose word it takes for who signed in.
    SignIns(SignIns),
    /// Whether the space's replicas index its values for search.
    Searchable(Searchable),
    /// Whether the space's replicas keep what each write changed.
    Recording(Recording),
    /// What the app of this name may reach outside its area.
    Grants(AppName, Grants),
    /// What the app of this name may spend.
    Limits(AppName, Limits),
    /// That nobody may ask the app of this name for this, for so long.
    Pause(AppName, Requests, Duration),
    /// That it may be asked for this again, or for everything.
    Unpause(AppName, Option<Requests>),
    /// How many nodes answer the calls of the app of this name that only
    /// read.
    Reads(AppName, Reads),
    /// How large the space lets the body of an app be.
    Sizes(Sizes),
}

impl Installation {
    /// What `verb`, with `words` after it, asks for: `None` when it asks
    /// for nothing of the sort.
    #[must_use]
    pub fn parse(verb: &str, words: &[&str]) -> Option<Self> {
        Some(match (verb, words) {
            ("install", [app, file]) => Self::App(app.parse().ok()?, PathBuf::from(file)),
            ("install", [app, file, "leaving", format]) => {
                let format = format.parse().ok()?;
                Self::Leaving(app.parse().ok()?, PathBuf::from(file), format)
            }
            ("try", [app, file]) => Self::Trial(app.parse().ok()?, PathBuf::from(file)),
            ("config", [app, "none"]) => Self::Config(app.parse().ok()?, None),
            ("config", [app, file]) => Self::Config(app.parse().ok()?, Some(PathBuf::from(file))),
            ("switch", [app, edition]) => Self::Switch(app.parse().ok()?, edition.parse().ok()?),
            ("rollback", [app]) => Self::Rollback(app.parse().ok()?),
            ("uninstall", [app]) => Self::Removal(app.parse().ok()?),
            ("writers", [writers]) => Self::Writers(writers.parse().ok()?),
            ("fuel", [fuel]) => Self::Fuel(fuel.parse().ok()?),
            ("read-fuel", [fuel]) => Self::ReadFuel(fuel.parse().ok()?),
            ("memory", [heap]) => Self::Heap(heap.parse().ok()?),
            ("http", bodies) => Self::Bodies(bodies.join(" ").parse().ok()?),
            ("outcalls", places) => Self::Destinations(places.join(" ").parse().ok()?),
            ("daemons", daemons) => Self::Daemons(daemons.join(" ").parse().ok()?),
            ("sign-ins", apps) => Self::SignIns(apps.join(" ").parse().ok()?),
            ("grant", [app, grants @ ..]) if !grants.is_empty() => {
                Self::Grants(app.parse().ok()?, granted(grants)?)
            }
            ("limit", [app, limits @ ..]) => Self::Limits(app.parse().ok()?, limited(limits)?),
            ("pause", [app, asked @ .., "for", time]) => {
                Self::Pause(app.parse().ok()?, paused(asked)?, length(time, LONGEST)?)
            }
            ("unpause", [app]) => Self::Unpause(app.parse().ok()?, None),
            ("unpause", [app, asked @ ..]) => {
                Self::Unpause(app.parse().ok()?, Some(paused(asked)?))
            }
            ("reads", [app, reads]) => Self::Reads(app.parse().ok()?, reads.parse().ok()?),
            ("sizes", sizes) => Self::Sizes(sized(sizes)?),
            ("searchable", [searchable]) => Self::Searchable(searchable.parse().ok()?),
            ("changes", [recording]) => Self::Recording(recording.parse().ok()?),
            _ => return None,
        })
    }

    /// The app whose versions kept say what this installs, if any do.
    #[must_use]
    pub const fn turns(&self) -> Option<&AppName> {
        if let Self::Switch(app, _) | Self::Rollback(app) = self {
            Some(app)
        } else {
            None
        }
    }

    /// What the shards are told, with the body of an app read from its
    /// file, where `kept` are the versions of [`Installation::turns`]'s app
    /// that the space keeps, if it installed it.
    ///
    /// # Errors
    ///
    /// When the file cannot be read, or the version is not kept.
    pub fn read(self, kept: Option<&Editions>) -> Result<Install, Untold> {
        Ok(match self {
            Self::App(app, file) => Install::App {
                app,
                body: body_in(file)?,
            },
            Self::Leaving(app, file, format) => Install::Leaving {
                app,
                body: body_in(file)?,
                format,
            },
            Self::Trial(app, file) => Install::Trial {
                app,
                body: body_in(file)?,
            },
            Self::Config(app, file) => Install::Config {
                app,
                config: file.map(config_in).transpose()?.unwrap_or_default(),
            },
            Self::Switch(app, edition) => {
                let kept = kept.ok_or_else(|| Untold::Uninstalled(app.clone()))?;
                match kept.shown(Some(edition)) {
                    Some(digest) => Install::Switch { app, digest },
                    None => return Err(Untold::Unkept(app, edition)),
                }
            }
            Self::Rollback(app) => {
                let kept = kept.ok_or_else(|| Untold::Uninstalled(app.clone()))?;
                match kept.roles().find(|(role, _)| *role == Role::Before) {
                    Some((_, digest)) => Install::Switch { app, digest },
                    None => return Err(Untold::Unprecedented(app)),
                }
            }
            Self::Removal(app) => Install::Removal(app),
            Self::Writers(writers) => Install::Writers(writers),
            Self::Fuel(fuel) => Install::Fuel(fuel),
            Self::ReadFuel(fuel) => Install::ReadFuel(fuel),
            Self::Heap(heap) => Install::Heap(heap),
            Self::Bodies(bodies) => Install::Bodies(bodies),
            Self::Destinations(destinations) => Install::Destinations(destinations),
            Self::Daemons(daemons) => Install::Daemons(daemons),
            Self::SignIns(apps) => Install::SignIns(apps),
            Self::Searchable(searchable) => Install::Searchable(searchable),
            Self::Recording(recording) => Install::Recording(recording),
            Self::Grants(app, grants) => Install::Grants { app, grants },
            Self::Limits(app, limits) => Install::Limits { app, limits },
            Self::Pause(app, asked, time) => {
                let until = Deadline::of(SystemTime::now()).after(time);
                let pausing = Pausing::Also(Pause::new(asked, until));
                Install::Pause { app, pausing }
            }
            Self::Unpause(app, asked) => {
                let pausing = asked.map_or(Pausing::Only(Pauses::NONE), Pausing::Lift);
                Install::Pause { app, pausing }
            }
            Self::Reads(app, reads) => Install::Reads { app, reads },
            Self::Sizes(sizes) => Install::Sizes(sizes),
        })
    }
}

/// What is to become of the version of an app that is on its way to everybody.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Steer {
    /// How far it is.
    Tell,
    /// To set out: the version, which the app keeps, by the plan.
    Begin(Edition, Plan),
    /// To take its next step now.
    Next,
    /// To go on once its step's time is over, or not to.
    Pace(Pace),
    /// To go to nobody any more.
    Abort,
}

impl Steer {
    /// What `words` ask, those after the app: `begin <version> [<plan>]`,
    /// `next`, `hold`, `resume`, `abort` or none.
    #[must_use]
    pub fn parse(words: &[&str]) -> Option<Self> {
        Some(match words {
            [] => Self::Tell,
            ["begin", version] => Self::Begin(version.parse().ok()?, Plan::default()),
            ["begin", version, plan @ ..] => {
                Self::Begin(version.parse().ok()?, plan.join(" ").parse().ok()?)
            }
            ["next"] => Self::Next,
            ["hold"] => Self::Pace(Pace::Held),
            ["resume"] => Self::Pace(Pace::Going),
            ["abort"] => Self::Abort,
            _ => return None,
        })
    }
}

/// What a controller asks of the apps of a space.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Inquiry {
    /// This change.
    Change(Installation),
    /// Which versions of an app it keeps.
    Versions(AppName),
    /// Which versions an app was given, when, and by whom.
    History(AppName),
    /// How the version of an app that some people get first goes on.
    Rollout(AppName, Steer),
    /// How far an app is with the data it keeps.
    Migrations(AppName),
    /// What nobody may ask an app for a while.
    Pauses(AppName),
    /// Who may put versions of its apps from a CI service, or a change to
    /// that.
    Publishers(Publishing),
}

impl Inquiry {
    /// The inquiry `verb` makes of `words`: `versions`, `history`, `rollout`,
    /// `migrations`, `pauses`, `publishers`, or a change that [`Installation::parse`] names.
    #[must_use]
    pub fn parse(verb: &str, words: &[&str]) -> Option<Self> {
        match (verb, words) {
            ("versions", [app]) => app.parse().ok().map(Self::Versions),
            ("history", [app]) => app.parse().ok().map(Self::History),
            ("rollout", [app, words @ ..]) => {
                Some(Self::Rollout(app.parse().ok()?, Steer::parse(words)?))
            }
            ("migrations", [app]) => app.parse().ok().map(Self::Migrations),
            ("pauses", [app]) => app.parse().ok().map(Self::Pauses),
            ("publishers", words) => Publishing::parse(words).map(Self::Publishers),
            _ => Installation::parse(verb, words).map(Self::Change),
        }
    }
}

/// The body of an app that `file` holds.
fn body_in(file: PathBuf) -> Result<Vec<u8>, Untold> {
    std::fs::read(&file).map_err(|error| Untold::Unread { file, error })
}

/// What `file` tells the setup of an app.
fn config_in(file: PathBuf) -> Result<Config, Untold> {
    match std::fs::read(&file) {
        Ok(told) => Config::new(told).map_err(|error| Untold::Long { file, error }),
        Err(error) => Err(Untold::Unread { file, error }),
    }
}

/// The limits `words` name: none for `none`.
fn limited(words: &[&str]) -> Option<Limits> {
    match words {
        ["none"] => Some(Limits::NONE),
        _ => words.join(" ").parse().ok(),
    }
}

/// What `words` say to ask an app for: a path, after a method if only that one
/// counts, or a method alone for all of its paths, or everything.
fn paused(words: &[&str]) -> Option<Requests> {
    let asked = match words {
        [] => "/*".to_owned(),
        [method] if !method.starts_with('/') => format!("{method} /*"),
        words => words.join(" "),
    };
    asked.parse().ok()
}

/// The sizes `words` name: the default for `default`.
fn sized(words: &[&str]) -> Option<Sizes> {
    match words {
        ["default"] => Some(Sizes::DEFAULT),
        _ => words.join(" ").parse().ok(),
    }
}

/// The grants `words` name: none for `none`.
fn granted(words: &[&str]) -> Option<Grants> {
    match words {
        ["none"] => Some(Grants::NONE),
        _ => words.join(" ").parse().ok(),
    }
}

/// What is asked of a space's publishers.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Publishing {
    /// Who they are.
    List,
    /// One more, which is to get a number.
    Add(Enrolment),
    /// That the one with this number is one no more.
    Remove(PublisherId),
}

impl Publishing {
    /// What `words` ask: nothing to list them, `add <app> <publisher>` or
    /// `remove <number>`.
    #[must_use]
    pub fn parse(words: &[&str]) -> Option<Self> {
        match words {
            [] => Some(Self::List),
            ["add", enrolment @ ..] => enrolment.join(" ").parse().ok().map(Self::Add),
            ["remove", id] => id.parse().ok().map(Self::Remove),
            _ => None,
        }
    }

    /// This, for the meta shard to do, with a number drawn at random for one
    /// more.
    ///
    /// # Errors
    ///
    /// When the machine has no random bytes.
    pub fn numbered(self) -> io::Result<Enrolling> {
        Ok(match self {
            Self::List => Enrolling::List,
            Self::Add(enrolment) => {
                let mut id = [0; 16];
                getrandom::fill(&mut id).map_err(io::Error::other)?;
                Enrolling::Add(PublisherId::new(id), enrolment)
            }
            Self::Remove(id) => Enrolling::Remove(id),
        })
    }
}

#[cfg(test)]
mod tests {
    use oleaph_data::Format;
    use oleaph_meta::Enrolling;
    use oleaph_storage::{
        Config, Deadline, Debut, Digest, Edition, Editions, Install, Pauses, Pausing,
    };

    use oleaph_rollout::{Pace, Plan};

    use super::{Duration, SystemTime};
    use super::{Inquiry, Installation, Publishing, Steer};

    /// What `line` asks for.
    fn asked(line: &str) -> Option<Inquiry> {
        let words: Vec<&str> = line.split(' ').collect();
        let (verb, words) = words.split_first()?;
        Inquiry::parse(verb, words)
    }

    /// The versions of an app that ran `a` and then `b`, with `c` tried.
    fn kept() -> Editions {
        let mut kept = Editions::new(Digest::component(b"a"));
        kept.take(Digest::component(b"b"), Debut::Live);
        kept.take(Digest::component(b"c"), Debut::Trial);
        kept
    }

    fn edition(body: &[u8]) -> Edition {
        Edition::of(Digest::component(body))
    }

    /// What `line` changes, as the versions kept of the shop say.
    fn turning(line: &str) -> Installation {
        let Some(Inquiry::Change(installation)) = asked(line) else {
            panic!("{line} changes something");
        };
        assert_eq!(installation.turns(), Some(&"shop".parse().unwrap()));
        installation
    }

    fn switch(body: &[u8]) -> Install {
        Install::Switch {
            app: "shop".parse().unwrap(),
            digest: Digest::component(body),
        }
    }

    #[test]
    fn a_line_tries_switches_and_goes_back() {
        let shop = || "shop".parse().unwrap();
        assert_eq!(asked("versions shop"), Some(Inquiry::Versions(shop())));
        assert_eq!(asked("history shop"), Some(Inquiry::History(shop())));
        assert_eq!(asked("history"), None, "of no app");
        let (version, plan) = (edition(b"c"), "5% 1h, 50% 1h".parse().unwrap());
        for (words, steer) in [
            ("", Steer::Tell),
            (" next", Steer::Next),
            (" hold", Steer::Pace(Pace::Held)),
            (" resume", Steer::Pace(Pace::Going)),
            (" abort", Steer::Abort),
            (
                &format!(" begin {version}"),
                Steer::Begin(version, Plan::default()),
            ),
            (
                &format!(" begin {version} 5% 1h, 50% 1h"),
                Steer::Begin(version, plan),
            ),
        ] {
            let line = format!("rollout shop{words}");
            assert_eq!(asked(&line), Some(Inquiry::Rollout(shop(), steer)));
        }
        for bad in [
            "rollout",
            "rollout shop on",
            "rollout shop begin 1",
            "rollout shop next 1",
        ] {
            assert_eq!(asked(bad), None, "{bad}");
        }
        assert_eq!(asked("migrations shop"), Some(Inquiry::Migrations(shop())));
        assert_eq!(asked("migrations"), None, "of no app");
        assert_eq!(
            asked("publishers"),
            Some(Inquiry::Publishers(Publishing::List))
        );
        let tries = Inquiry::Change(Installation::Trial(shop(), "a.wasm".into()));
        assert_eq!(asked("try shop a.wasm"), Some(tries));
        let leaving = Installation::Leaving(shop(), "a.wasm".into(), Format::new(2));
        let leaving = Some(Inquiry::Change(leaving));
        assert_eq!(asked("install shop a.wasm leaving 2"), leaving);
        assert_eq!(asked("install shop a.wasm leaving 0"), None);
        assert_eq!(asked("switch shop abc"), None, "no version");
        let line = format!("switch shop {}", edition(b"c"));
        assert_eq!(turning(&line).read(Some(&kept())).unwrap(), switch(b"c"));
        assert_eq!(
            turning("rollback shop").read(Some(&kept())).unwrap(),
            switch(b"a"),
            "to the one before"
        );
    }

    #[test]
    fn a_line_pauses_an_app_for_a_while() {
        let told = |line: &str| match asked(line) {
            Some(Inquiry::Change(installation)) => match installation.read(None) {
                Ok(Install::Pause { app, pausing }) if app.as_str() == "shop" => Some(pausing),
                _ => None,
            },
            _ => None,
        };
        let from = Deadline::of(SystemTime::now());
        for (line, paused, seconds) in [
            ("pause shop for 30m", "/*", 30 * 60),
            ("pause shop /login for 2h", "/login", 2 * 60 * 60),
            ("pause shop POST for 1m", "POST /*", 60),
            (
                "pause shop POST /login for 30d",
                "POST /login",
                30 * 24 * 60 * 60,
            ),
        ] {
            let Some(Pausing::Also(pause)) = told(line) else {
                panic!("{line} pauses something");
            };
            assert_eq!(pause.asked().to_string(), paused);
            let time = pause.until().since(from);
            let least = Duration::from_secs(seconds);
            let most = least.saturating_add(Duration::from_secs(50));
            assert!((least..most).contains(&time.saturating_add(Duration::from_millis(1))));
        }
        let lift = |asked: &str| Some(Pausing::Lift(asked.parse().unwrap()));
        assert_eq!(told("unpause shop"), Some(Pausing::Only(Pauses::NONE)));
        assert_eq!(told("unpause shop /login"), lift("/login"));
        assert_eq!(told("unpause shop POST"), lift("POST /*"));
        let pauses = Inquiry::Pauses("shop".parse().unwrap());
        assert_eq!(asked("pauses shop"), Some(pauses));
        for bad in [
            "pause shop",
            "pause shop /login",
            "pause shop for",
            "pause shop for 31d",
            "pause shop for 0m",
            "pause shop login for 1h",
            "pause shop /login POST for 1h",
            "unpause",
            "unpause shop login",
            "pauses",
        ] {
            assert_eq!(asked(bad), None, "{bad}");
        }
    }

    #[test]
    fn a_setup_is_told_what_a_file_holds() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("shop.json");
        let it = format!("config shop {}", file.display());
        let read = |line: &str| {
            let Some(Inquiry::Change(installation)) = asked(line) else {
                panic!("{line} changes something");
            };
            installation.read(None)
        };
        let telling = |config: &[u8]| Install::Config {
            app: "shop".parse().unwrap(),
            config: Config::new(config).unwrap(),
        };
        assert_eq!(read("config shop none").unwrap(), telling(b""));
        let unread = read(&it).unwrap_err().to_string();
        assert!(unread.contains("shop.json"), "{unread}");
        std::fs::write(&file, "{}").unwrap();
        assert_eq!(read(&it).unwrap(), telling(b"{}"));
        std::fs::write(&file, vec![b' '; Config::MOST + 1]).unwrap();
        let long = read(&it).unwrap_err().to_string();
        assert!(long.contains("bytes at most"), "{long}");
    }

    #[test]
    fn what_is_not_kept_is_not_switched_to() {
        let why = |line: &str, kept: Option<&Editions>| {
            let refused = turning(line).read(kept);
            refused.unwrap_err().to_string()
        };
        let lost = edition(b"lost");
        let line = format!("switch shop {lost}");
        assert_eq!(why(&line, None), "shop is not installed");
        assert_eq!(why("rollback shop", None), "shop is not installed");
        assert_eq!(
            why(&line, Some(&kept())),
            format!("no version {lost} of shop is kept")
        );
        let first = Editions::new(Digest::component(b"a"));
        assert_eq!(
            why("rollback shop", Some(&first)),
            "no version of shop from before the one it runs is kept"
        );
    }

    /// What `line` asks.
    fn publishing(line: &str) -> Option<Publishing> {
        Publishing::parse(&line.split_whitespace().collect::<Vec<_>>())
    }

    #[test]
    fn a_line_lists_adds_and_removes_publishers() {
        let shop = "shop github https://token.actions.githubusercontent.com 1 2 a.yml live tags";
        assert_eq!(publishing(""), Some(Publishing::List));
        assert_eq!(
            publishing(&format!("add {shop}")),
            Some(Publishing::Add(shop.parse().unwrap()))
        );
        let id = "0123456789abcdef".repeat(2);
        assert_eq!(
            publishing(&format!("remove {id}")),
            Some(Publishing::Remove(id.parse().unwrap()))
        );
        for wrong in ["add", "add shop", "remove", "remove 1", "list"] {
            assert_eq!(publishing(wrong), None, "{wrong}");
        }
    }

    #[test]
    fn each_publisher_gets_a_number_of_its_own() {
        let shop = "shop github https://token.actions.githubusercontent.com 1 2 a.yml live tags";
        let number = || {
            let added = Publishing::Add(shop.parse().unwrap()).numbered().unwrap();
            let Enrolling::Add(id, enrolment) = added else {
                panic!("{added:?}");
            };
            assert_eq!(enrolment.to_string(), shop);
            id
        };
        assert_ne!(number(), number());
    }
}
