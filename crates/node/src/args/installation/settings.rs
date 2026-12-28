//! How the apps of a project are deployed, as its `oleaph.toml` says.

use std::collections::BTreeMap;
use std::fmt::Display;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::str::FromStr;

use oleaph_jobs::{PublisherId, Right};
use oleaph_meta::SpaceName;
use oleaph_rollout::Plan;
use oleaph_storage::AppName;
use serde::{Deserialize, Deserializer, de};

use crate::args::installation::job::{Doing, Job, Origin};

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

/// Where the jobs of a publisher put an app: each is what the option of the
/// same name says.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub(crate) struct Place {
    #[serde(default, deserialize_with = "spelled_if_any")]
    to: Option<Origin>,
    #[serde(default, deserialize_with = "spelled_if_any")]
    publisher: Option<PublisherId>,
    /// The one that shows its pull requests, which has no right to more.
    #[serde(default, deserialize_with = "spelled_if_any")]
    pr_publisher: Option<PublisherId>,
    #[serde(default = "SpaceName::default_name", deserialize_with = "spelled")]
    space: SpaceName,
    from: Option<PathBuf>,
    /// By which steps a version goes to everybody, if not at once.
    #[serde(default, deserialize_with = "spelled_if_any")]
    rollout: Option<Plan>,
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

    /// The job that asks there for what `asked` says to `app`.
    ///
    /// # Errors
    ///
    /// When it does not say where, or no publisher that may.
    pub(super) fn job(self, app: AppName, asked: (Doing, Right)) -> Result<Job, Unsettled> {
        let (Some(to), Some(publisher)) = (self.to, self.publisher) else {
            return Err(Unsettled::Nowhere(app));
        };
        let publisher = match asked.1 {
            Right::PullRequest(_) | Right::Closing(_) => {
                self.pr_publisher.ok_or(Unsettled::Unshown(app))?
            }
            Right::Live | Right::Candidate | _ => publisher,
        };
        Ok(Job::new(to, (self.space, publisher), asked))
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use oleaph_jobs::Right;
    use oleaph_storage::AppName;

    use super::{Settings, Unsettled};
    use crate::args::installation::job::{Doing, Job};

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
             [deploy.slow]\nrollout = '5% 1h, 50% 1h'\n"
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
            let read = shop.clone().job(app("shop"), asked).unwrap();
            assert_eq!(read, told, "{right}: all of it");
        }
        let site = settings.take(&app("site")).unwrap();
        assert_eq!(site.folder(), None, "a build's own");
        let pull = (Doing::Putting, Right::PullRequest(12));
        let unshown = site.clone().job(app("site"), pull).unwrap_err();
        assert!(matches!(unshown, Unsettled::Unshown(_)), "{unshown}");
        let live = (Doing::Putting, Right::Live);
        let plain = job("http://localhost:1", ("default", ID), live);
        let read = site.clone().job(app("site"), live).unwrap();
        assert_eq!(read, plain, "unless it says");
        assert_eq!(site.plan(), None, "to everybody at once");
        let slow = settings.take(&app("slow")).unwrap();
        assert_eq!(slow.plan().unwrap().to_string(), "5% 1h, 50% 1h");
        let nowhere = slow.job(app("slow"), live).unwrap_err();
        assert!(matches!(nowhere, Unsettled::Nowhere(_)), "{nowhere}");
        let other = settings.take(&app("other"));
        assert_eq!(other, None, "an app it says nothing of");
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
            assert_eq!(
                place.clone().job(shop.clone(), asked).unwrap(),
                told,
                "{right}"
            );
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
