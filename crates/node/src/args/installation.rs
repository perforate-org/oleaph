//! What to change of the apps a namespace installs, as a line of the
//! console or a command line names it.

use std::io;
use std::path::PathBuf;

use oleaph_storage::{
    AppName, Bodies, Destinations, Fuel, Grants, Heap, Install, Limits, ReadFuel, Searchable,
    Sizes, Writers,
};

/// The file of an app's body could not be read.
#[derive(Debug, thiserror::Error)]
#[error("{}: {error}", .file.display())]
pub struct Unread {
    file: PathBuf,
    #[source]
    error: io::Error,
}

/// What to install in a namespace.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Installation {
    /// The app of this name, as the Wasm component this file holds.
    App(AppName, PathBuf),
    /// No app of this name any more.
    Removal(AppName),
    /// Who may write the namespace.
    Writers(Writers),
    /// The fuel a call in the namespace may burn, if it may write.
    Fuel(Fuel),
    /// The fuel a call in the namespace that only reads may burn.
    ReadFuel(ReadFuel),
    /// How much memory the call of an app in the namespace may hold.
    Heap(Heap),
    /// How large the bodies of requests to the namespace's apps, and of
    /// their responses, may be.
    Bodies(Bodies),
    /// Where the namespace's apps may call out to.
    Destinations(Destinations),
    /// Whether the namespace's replicas index its values for search.
    Searchable(Searchable),
    /// What the app of this name may reach outside its space.
    Grants(AppName, Grants),
    /// What the app of this name may spend.
    Limits(AppName, Limits),
    /// How large the namespace lets the body of an app be.
    Sizes(Sizes),
}

impl Installation {
    /// What `verb`, with `words` after it, asks for: `None` when it asks
    /// for nothing of the sort.
    #[must_use]
    pub fn parse(verb: &str, words: &[&str]) -> Option<Self> {
        Some(match (verb, words) {
            ("install", [app, file]) => Self::App(app.parse().ok()?, PathBuf::from(file)),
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

    /// What the shards are told, with the body of an app read from its
    /// file.
    ///
    /// # Errors
    ///
    /// When the file cannot be read.
    pub fn read(self) -> Result<Install, Unread> {
        Ok(match self {
            Self::App(app, file) => match std::fs::read(&file) {
                Ok(body) => Install::App { app, body },
                Err(error) => return Err(Unread { file, error }),
            },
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
