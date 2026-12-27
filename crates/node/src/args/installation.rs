//! What to change of the apps a space installs, as a line of the
//! console or a command line names it.

use std::io;
use std::path::{Path, PathBuf};

use oleaph_storage::{
    AppName, Bodies, Debut, Destinations, Digest, Edition, Editions, Fuel, Grants, Heap, Install,
    Limits, ReadFuel, Searchable, Sizes, Writers,
};

use self::publishing::Publishing;
use crate::args::{Joining, Joins, Taken, UsageError, read};

pub mod publishing;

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
    /// The Wasm component this file holds, kept beside the version the app
    /// of this name runs, to be tried.
    Trial(AppName, PathBuf),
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
    /// Whether the space's replicas index its values for search.
    Searchable(Searchable),
    /// What the app of this name may reach outside its area.
    Grants(AppName, Grants),
    /// What the app of this name may spend.
    Limits(AppName, Limits),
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
            ("try", [app, file]) => Self::Trial(app.parse().ok()?, PathBuf::from(file)),
            ("switch", [app, edition]) => Self::Switch(app.parse().ok()?, edition.parse().ok()?),
            ("rollback", [app]) => Self::Rollback(app.parse().ok()?),
            ("uninstall", [app]) => Self::Removal(app.parse().ok()?),
            ("writers", [writers]) => Self::Writers(writers.parse().ok()?),
            ("fuel", [fuel]) => Self::Fuel(fuel.parse().ok()?),
            ("read-fuel", [fuel]) => Self::ReadFuel(fuel.parse().ok()?),
            ("memory", [heap]) => Self::Heap(heap.parse().ok()?),
            ("http", bodies) => Self::Bodies(bodies.join(" ").parse().ok()?),
            ("outcalls", places) => Self::Destinations(places.join(" ").parse().ok()?),
            ("grant", [app, grants @ ..]) if !grants.is_empty() => {
                Self::Grants(app.parse().ok()?, granted(grants)?)
            }
            ("limit", [app, limits @ ..]) => Self::Limits(app.parse().ok()?, limited(limits)?),
            ("sizes", sizes) => Self::Sizes(sized(sizes)?),
            ("searchable", [searchable]) => Self::Searchable(searchable.parse().ok()?),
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
            Self::Trial(app, file) => Install::Trial {
                app,
                body: body_in(file)?,
            },
            Self::Switch(app, edition) => {
                let kept = kept.ok_or_else(|| Untold::Uninstalled(app.clone()))?;
                match kept.named(edition) {
                    Some(digest) => Install::Switch { app, digest },
                    None => return Err(Untold::Unkept(app, edition)),
                }
            }
            Self::Rollback(app) => {
                let kept = kept.ok_or_else(|| Untold::Uninstalled(app.clone()))?;
                match kept.before().first() {
                    Some(&digest) => Install::Switch { app, digest },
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
            Self::Searchable(searchable) => Install::Searchable(searchable),
            Self::Grants(app, grants) => Install::Grants { app, grants },
            Self::Limits(app, limits) => Install::Limits { app, limits },
            Self::Sizes(sizes) => Install::Sizes(sizes),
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
    /// Who may put versions of its apps from a CI service, or a change to
    /// that.
    Publishers(Publishing),
}

impl Inquiry {
    /// The inquiry `verb` makes of `words`: `versions`, `publishers`, or a
    /// change that [`Installation::parse`] names.
    #[must_use]
    pub fn parse(verb: &str, words: &[&str]) -> Option<Self> {
        match (verb, words) {
            ("versions", [app]) => app.parse().ok().map(Self::Versions),
            ("publishers", words) => Publishing::parse(words).map(Self::Publishers),
            _ => Installation::parse(verb, words).map(Self::Change),
        }
    }
}

/// Where a build leaves an app and its files, unless told.
const BUILT: &str = "dist/oleaph";

/// An app that is to be put in place with its files, from the folder that a
/// build left, and how whoever does so joins the space's cluster.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Deploying {
    joining: Joining,
    app: AppName,
    debut: Debut,
    folder: PathBuf,
}

impl Deploying {
    /// Reads the arguments after `deploy`.
    pub(super) fn parse(mut args: impl Iterator<Item = String>) -> Result<Self, UsageError> {
        let app = args.next().ok_or(UsageError::Missing("deploy <app>"))?;
        let app = read("deploy", &app, |name| name.parse().ok())?;
        let mut joins = Joins::default();
        let (mut debut, mut folder) = (Debut::Live, PathBuf::from(BUILT));
        while let Some(arg) = args.next() {
            if joins.take(&arg, &mut args)? == Taken::Taken {
                continue;
            }
            match arg.as_str() {
                "--preview" => debut = Debut::Trial,
                "--from" => {
                    let from = args.next().ok_or(UsageError::Missing("--from"))?;
                    folder = PathBuf::from(from);
                }
                _ => return Err(UsageError::Option(arg)),
            }
        }
        Ok(Self {
            joining: joins.joining()?,
            app,
            debut,
            folder,
        })
    }

    /// How it joins its cluster, and the space of the app.
    #[must_use]
    pub const fn joining(&self) -> &Joining {
        &self.joining
    }

    /// The app.
    #[must_use]
    pub const fn app(&self) -> &AppName {
        &self.app
    }

    /// Whether the version is to run, or to be tried beside the one that
    /// does.
    #[must_use]
    pub const fn debut(&self) -> Debut {
        self.debut
    }

    /// Where the build left it.
    #[must_use]
    pub fn folder(&self) -> &Path {
        &self.folder
    }
}

/// The body of an app that `file` holds.
fn body_in(file: PathBuf) -> Result<Vec<u8>, Untold> {
    std::fs::read(&file).map_err(|error| Untold::Unread { file, error })
}

/// `done`, which says that `install` was, with the version of the app it
/// brings or switches to, for whoever asked for it to know.
#[must_use]
pub fn naming(install: &Install, done: &str) -> String {
    let (app, digest) = if let Install::App { app, body } | Install::Trial { app, body } = install {
        (app, Digest::component(body))
    } else if let Install::Switch { app, digest } = install {
        (app, *digest)
    } else {
        return done.to_owned();
    };
    format!("{done}: version {} of {app}", Edition::of(digest))
}

/// The versions of an app that `kept` says are, a line each, the one it runs
/// first: `live`, `before` or `tried`, and the version.
#[must_use]
pub fn listed(kept: &Editions) -> String {
    let line = |stage: &str, digest: Digest| format!("{stage} {}", Edition::of(digest));
    std::iter::once(line("live", kept.live()))
        .chain(kept.before().iter().map(|digest| line("before", *digest)))
        .chain(kept.tried().iter().map(|digest| line("tried", *digest)))
        .collect::<Vec<_>>()
        .join("\n")
}

/// The limits `words` name: none for `none`.
fn limited(words: &[&str]) -> Option<Limits> {
    match words {
        ["none"] => Some(Limits::NONE),
        _ => words.join(" ").parse().ok(),
    }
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

#[cfg(test)]
mod tests {
    use oleaph_storage::{Debut, Digest, Edition, Editions, Install};

    use super::{Inquiry, Installation, Publishing, listed, naming};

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
        assert_eq!(
            asked("publishers"),
            Some(Inquiry::Publishers(Publishing::List))
        );
        let tries = Inquiry::Change(Installation::Trial(shop(), "a.wasm".into()));
        assert_eq!(asked("try shop a.wasm"), Some(tries));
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

    #[test]
    fn the_versions_kept_are_listed_and_the_one_installed_is_named() {
        let [a, b, c] = [b"a", b"b", b"c"].map(|body| edition(body));
        assert_eq!(listed(&kept()), format!("live {b}\nbefore {a}\ntried {c}"));
        assert_eq!(
            naming(&switch(b"a"), "ok"),
            format!("ok: version {a} of shop")
        );
        let removal = Install::Removal("shop".parse().unwrap());
        assert_eq!(naming(&removal, "ok"), "ok");
    }
}
