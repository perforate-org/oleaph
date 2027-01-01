//! How the apps of a project are deployed, as its `oleaph.toml` says.

use std::collections::BTreeMap;
use std::fmt::Display;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::str::FromStr;

use oleaph_jobs::{PublisherId, Right};
use oleaph_meta::SpaceName;
use oleaph_rollout::Plan;
use oleaph_storage::{AppName, BadConfig, Config};
use serde::{Deserialize, Deserializer, de};

use crate::args::project::job::{Doing, Job, Origin};

/// The settings could not be told from the file.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Unsettled {
    /// The file could not be read.
    #[error("{}: {error}", .file.display())]
    Unread {
        /// The file.
        file: PathBuf,
        /// Why it could not.
        #[source]
        error: io::Error,
    },
    /// The file does not say settings.
    #[error("{}: {error}", .file.display())]
    Misread {
        /// The file.
        file: PathBuf,
        /// What is wrong with it, and where.
        #[source]
        error: Box<toml::de::Error>,
    },
    /// Neither the command nor the file says where the app goes.
    #[error(
        "where does {0} go? Give --dir with --peer or --charter, or --to with --publisher, or \
         write to and publisher in [deploy.{0}] in oleaph.toml"
    )]
    Nowhere(AppName),
    /// The file does not say who puts the app's versions for pull requests.
    #[error(
        "who shows {0}'s pull requests? Write pr-publisher in [deploy.{0}] in oleaph.toml, the \
         number of a publisher with the right `pr`"
    )]
    Unshown(AppName),
}

/// What the file says.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Settings {
    /// By the name of the app.
    #[serde(default)]
    deploy: BTreeMap<String, Place>,
}

/// How an app is deployed.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(try_from = "Written")]
pub(crate) struct Place {
    /// Where its jobs put it, if any do.
    jobs: Option<Jobs>,
    from: Option<PathBuf>,
    /// What its setup is told.
    setup: Config,
    /// By which steps a version goes to everybody, if not at once.
    rollout: Option<Plan>,
    updates: Updates,
}

/// Who sees to it that an app is built again once what it was built with has a
/// vulnerability.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Updates {
    /// A job of its repository that looks each day.
    #[default]
    Automatic,
    /// Its people: such a job leaves it to them.
    Manual,
}

/// Where the jobs of a publisher put an app.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Jobs {
    to: Origin,
    publisher: PublisherId,
    /// The one that shows its pull requests, which has no right to more.
    pr_publisher: Option<PublisherId>,
    space: SpaceName,
}

/// What the file says of an app: each is what the option of the same name
/// says, but for `setup`, which its setup is told as JSON.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
struct Written {
    #[serde(default, deserialize_with = "spelled_if_any")]
    to: Option<Origin>,
    #[serde(default, deserialize_with = "spelled_if_any")]
    publisher: Option<PublisherId>,
    #[serde(default, deserialize_with = "spelled_if_any")]
    pr_publisher: Option<PublisherId>,
    #[serde(default, deserialize_with = "spelled_if_any")]
    space: Option<SpaceName>,
    from: Option<PathBuf>,
    setup: Option<toml::Table>,
    #[serde(default, deserialize_with = "spelled_if_any")]
    rollout: Option<Plan>,
    #[serde(default)]
    security_updates: Updates,
}

/// What the file says of an app does not go together.
#[derive(Debug, thiserror::Error)]
enum Amiss {
    /// It says something of the jobs, and not this.
    #[error("missing field `{0}`")]
    Missing(&'static str),
    /// JSON has no such number.
    #[error("`setup` has a number that is not finite")]
    Endless,
    #[error(transparent)]
    Long(#[from] BadConfig),
}

impl TryFrom<Written> for Place {
    type Error = Amiss;

    fn try_from(written: Written) -> Result<Self, Amiss> {
        let Written {
            to,
            publisher,
            pr_publisher,
            space,
            from,
            setup,
            rollout,
            security_updates,
        } = written;
        let jobs = match (to, publisher) {
            (Some(to), Some(publisher)) => Some(Jobs {
                to,
                publisher,
                pr_publisher,
                space: space.unwrap_or_else(SpaceName::default_name),
            }),
            (Some(_), None) => return Err(Amiss::Missing("publisher")),
            (None, None) if pr_publisher.is_none() && space.is_none() => None,
            (None, _) => return Err(Amiss::Missing("to")),
        };
        let setup = match setup {
            Some(told) => Config::new(json(toml::Value::Table(told))?.to_string().into_bytes())?,
            None => Config::default(),
        };
        Ok(Self {
            jobs,
            from,
            setup,
            rollout,
            updates: security_updates,
        })
    }
}

/// What `told` says, as JSON: a date or a time as its text.
fn json(told: toml::Value) -> Result<serde_json::Value, Amiss> {
    Ok(match told {
        toml::Value::String(text) => text.into(),
        toml::Value::Integer(number) => number.into(),
        toml::Value::Float(number) => serde_json::Number::from_f64(number)
            .ok_or(Amiss::Endless)?
            .into(),
        toml::Value::Boolean(held) => held.into(),
        toml::Value::Datetime(moment) => moment.to_string().into(),
        toml::Value::Array(all) => all
            .into_iter()
            .map(json)
            .collect::<Result<Vec<_>, _>>()?
            .into(),
        toml::Value::Table(named) => named
            .into_iter()
            .map(|(name, its)| Ok((name, json(its)?)))
            .collect::<Result<serde_json::Map<_, _>, Amiss>>()?
            .into(),
    })
}

/// What a string spells.
fn spelled<'de, D, T>(from: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: FromStr<Err: Display>,
{
    let text = String::deserialize(from)?;
    text.parse().map_err(de::Error::custom)
}

/// What a string that need not be there spells.
fn spelled_if_any<'de, D, T>(from: D) -> Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: FromStr<Err: Display>,
{
    spelled(from).map(Some)
}

impl Settings {
    /// Those that `file` says: none if it is not there.
    ///
    /// # Errors
    ///
    /// When the file cannot be read, or says something else.
    pub(super) fn read(file: &Path) -> Result<Self, Unsettled> {
        let text = match std::fs::read_to_string(file) {
            Ok(text) => text,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Self::default()),
            Err(error) => {
                let file = file.to_owned();
                return Err(Unsettled::Unread { file, error });
            }
        };
        toml::from_str(&text).map_err(|error| Unsettled::Misread {
            file: file.to_owned(),
            error: Box::new(error),
        })
    }

    /// Whether `file` says something of `app`.
    ///
    /// # Errors
    ///
    /// Those of [`read`](Self::read).
    pub(crate) fn tell_of(file: &Path, app: &AppName) -> Result<bool, Unsettled> {
        Ok(Self::read(file)?.take(app).is_some())
    }

    /// What a file says for them to have the publishers `publisher` and
    /// `pulls` of `space`, those of its versions and of its pull requests, put
    /// `app` in place at the node `to`.
    pub(crate) fn section(
        app: &AppName,
        (to, space): (&Origin, &SpaceName),
        [publisher, pulls]: [PublisherId; 2],
    ) -> String {
        format!(
            "[deploy.{app}]\nto = \"{to}\"\nspace = \"{space}\"\npublisher = \"{publisher}\"\n\
             pr-publisher = \"{pulls}\"\n"
        )
    }

    /// What they say of `app`.
    pub(super) fn take(&mut self, app: &AppName) -> Option<Place> {
        self.deploy.remove(app.as_str())
    }
}

impl Place {
    /// The folder that the build leaves, if it is said.
    pub(super) fn folder(&self) -> Option<PathBuf> {
        self.from.clone()
    }

    /// By which steps a version goes to everybody, if not at once.
    pub(super) const fn plan(&self) -> Option<&Plan> {
        self.rollout.as_ref()
    }

    /// Who has it built again for a vulnerability.
    pub(super) const fn updates(&self) -> Updates {
        self.updates
    }

    /// What the setup of the app is told.
    pub(super) fn setup(&self) -> Config {
        self.setup.clone()
    }

    /// The job that asks for what `asked` says of `app`.
    ///
    /// # Errors
    ///
    /// When it is not said where jobs ask, or no publisher that may.
    pub(super) fn job(self, app: &AppName, asked: (Doing, Right)) -> Result<Job, Unsettled> {
        let jobs = self.jobs.ok_or_else(|| Unsettled::Nowhere(app.clone()))?;
        let publisher = match asked.1 {
            Right::PullRequest(_) | Right::Closing(_) => jobs
                .pr_publisher
                .ok_or_else(|| Unsettled::Unshown(app.clone()))?,
            Right::Live | Right::Candidate | _ => jobs.publisher,
        };
        Ok(Job::new(jobs.to, (jobs.space, publisher), asked))
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use oleaph_jobs::Right;
    use oleaph_storage::{AppName, Config};

    use super::{Settings, Unsettled, Updates};
    use crate::args::project::job::{Doing, Job};

    const ID: &str = "0123456789abcdef0123456789abcdef";

    const PULLS: &str = "fedcba9876543210fedcba9876543210";

    fn app(name: &str) -> AppName {
        name.parse().unwrap()
    }

    /// Why a file with `text` in it is refused.
    fn refused(text: &str) -> String {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("oleaph.toml");
        std::fs::write(&file, text).unwrap();
        Settings::read(&file).unwrap_err().to_string()
    }

    #[test]
    fn a_file_says_where_each_app_goes() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("oleaph.toml");
        let text = format!(
            "[deploy.shop]\nto = 'https://db.example/'\npublisher = '{ID}'\nspace = 'games'\n\
             from = 'out'\npr-publisher = '{PULLS}'\n[deploy.site]\nto = 'http://localhost:1'\npublisher = '{ID}'\n\
             [deploy.slow]\nrollout = '5% 1h, 50% 1h'\nsecurity-updates = 'manual'\n"
        );
        std::fs::write(&file, text).unwrap();
        let mut settings = Settings::read(&file).unwrap();
        let shop = settings.take(&app("shop")).unwrap();
        assert_eq!(shop.folder().as_deref(), Some(Path::new("out")), "folder");
        let job = |node: &str, (space, id): (&str, &str), asked| {
            let whose = (space.parse().unwrap(), id.parse().unwrap());
            Job::new(node.parse().unwrap(), whose, asked)
        };
        for (right, id) in [
            (Right::Live, ID),
            (Right::Candidate, ID),
            (Right::PullRequest(12), PULLS),
            (Right::Closing(12), PULLS),
        ] {
            let asked = (Doing::Telling, right);
            let told = job("https://db.example", ("games", id), asked);
            let read = shop.clone().job(&app("shop"), asked).unwrap();
            assert_eq!(read, told, "{right}: all of it");
        }
        let site = settings.take(&app("site")).unwrap();
        assert_eq!(site.folder(), None, "a build's own");
        assert_eq!(site.setup(), Config::default(), "told nothing");
        let pull = (Doing::Putting, Right::PullRequest(12));
        let unshown = site.clone().job(&app("site"), pull).unwrap_err();
        assert!(matches!(unshown, Unsettled::Unshown(_)), "{unshown}");
        let live = (Doing::Putting, Right::Live);
        let plain = job("http://localhost:1", ("default", ID), live);
        let read = site.clone().job(&app("site"), live).unwrap();
        assert_eq!(read, plain, "unless it says");
        assert_eq!(site.plan(), None, "to everybody at once");
        let slow = settings.take(&app("slow")).unwrap();
        assert_eq!(slow.plan().unwrap().to_string(), "5% 1h, 50% 1h");
        assert_eq!(
            (site.updates(), slow.updates()),
            (Updates::Automatic, Updates::Manual)
        );
        let nowhere = slow.job(&app("slow"), live).unwrap_err();
        assert!(matches!(nowhere, Unsettled::Nowhere(_)), "{nowhere}");
        let other = settings.take(&app("other"));
        assert_eq!(other, None, "an app it says nothing of");
    }

    #[test]
    fn a_file_says_what_a_setup_is_told_as_json() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("oleaph.toml");
        let text = "[deploy.shop.setup]\ncurrency = 'JPY'\nrates = [1, 0.5]\nopen = true\n\
                    since = 2026-12-28\n[deploy.shop.setup.of]\nname = \"a \\\"b\\\"\"\n";
        std::fs::write(&file, text).unwrap();
        let app = "shop".parse().unwrap();
        let shop = Settings::read(&file).unwrap().take(&app).unwrap();
        let told: serde_json::Value = serde_json::from_slice(shop.setup().bytes()).unwrap();
        let meant = serde_json::json!({
            "currency": "JPY",
            "rates": [1, 0.5],
            "open": true,
            "since": "2026-12-28",
            "of": {"name": "a \"b\""},
        });
        assert_eq!(told, meant);
        let nowhere = shop.job(&app, (Doing::Putting, Right::Live)).unwrap_err();
        assert!(matches!(nowhere, Unsettled::Nowhere(_)), "{nowhere}");
        let long = "a".repeat(Config::MOST);
        for (setup, tells) in [
            ("a = [{ b = inf }]", "not finite"),
            (&format!("a = '{long}'"), "bytes at most"),
        ] {
            let why = refused(&format!("[deploy.shop.setup]\n{setup}"));
            assert!(why.contains(tells), "{why}");
        }
    }

    #[test]
    fn a_section_says_where_an_app_goes() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("oleaph.toml");
        let shop = app("shop");
        let (to, space) = (
            "https://db.example".parse().unwrap(),
            "games".parse().unwrap(),
        );
        let ids = [ID, PULLS].map(|id| id.parse().unwrap());
        std::fs::write(&file, Settings::section(&shop, (&to, &space), ids)).unwrap();
        let place = Settings::read(&file).unwrap().take(&shop).unwrap();
        for (right, id) in [(Right::Live, ids[0]), (Right::PullRequest(1), ids[1])] {
            let asked = (Doing::Putting, right);
            let told = Job::new(to.clone(), (space.clone(), id), asked);
            assert_eq!(place.clone().job(&shop, asked).unwrap(), told, "{right}");
        }
    }

    #[test]
    fn no_file_says_nothing_and_a_wrong_one_is_refused() {
        let folder = tempfile::tempdir().unwrap();
        let none = Settings::read(&folder.path().join("oleaph.toml")).unwrap();
        assert_eq!(none, Settings::default(), "none is there");
        let unread = Settings::read(folder.path()).unwrap_err();
        assert!(matches!(unread, Unsettled::Unread { .. }), "{unread}");
        let to = "to = 'https://db.example'";
        for (text, tells) in [
            ("[deploy", "line 1"),
            ("[deployed.shop]", "unknown field `deployed`"),
            (
                &format!("[deploy.shop]\n{to}\nrollout = '5%'"),
                "not a step",
            ),
            (
                &format!("[deploy.shop]\npublisher = '{ID}'"),
                "missing field `to`",
            ),
            (
                &format!("[deploy.shop]\npr-publisher = '{ID}'"),
                "missing field `to`",
            ),
            ("[deploy.shop]\nspace = 'games'", "missing field `to`"),
            (
                "[deploy.shop]\nsecurity-updates = 'never'",
                "unknown variant `never`",
            ),
            (
                &format!("[deploy.shop]\n{to}\npublisher = '{ID}'\ntoken = 'a'"),
                "unknown field `token`",
            ),
            (
                &format!("[deploy.shop]\nto = 'http://db.example'\npublisher = '{ID}'"),
                "not https",
            ),
        ] {
            let why = refused(text);
            assert!(why.contains(tells), "{text}: {why}");
        }
    }
}
