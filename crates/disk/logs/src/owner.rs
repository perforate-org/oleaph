//! Whose logs they are, and the folder they lie in.

use std::path::{Path, PathBuf};

/// An app of a space, its database, or the node itself, which logs are kept
/// for.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Owner(Whose);

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum Whose {
    App(u64, Box<str>),
    Database(u64),
    Node,
}

impl Owner {
    /// What stands for a space's database among the names of its apps: none has
    /// a name like it.
    pub const DATABASE: &str = "@database";

    /// What the node itself is called, which is of no space.
    pub const NODE: &str = "@node";

    /// The app `app` of the space with the id `space`; `None` when `app` is
    /// not made of lowercase letters, digits and hyphens alone, as the name
    /// of an app is: it names a folder.
    #[must_use]
    pub fn new(space: u64, app: &str) -> Option<Self> {
        let allowed = |byte: u8| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-';
        let named = !app.is_empty() && app.bytes().all(allowed);
        named.then(|| Self(Whose::App(space, app.into())))
    }

    /// The database of the space with the id `space`, which is asked
    /// statements.
    #[must_use]
    pub const fn database(space: u64) -> Self {
        Self(Whose::Database(space))
    }

    /// The node itself, to which things happen.
    #[must_use]
    pub const fn node() -> Self {
        Self(Whose::Node)
    }

    /// The one of the space with the id `space` whose folder is `folder`.
    pub(crate) fn within(space: u64, folder: &str) -> Option<Self> {
        if folder == Self::DATABASE {
            Some(Self::database(space))
        } else {
            Self::new(space, folder)
        }
    }

    /// The id of its space; `None` for the node.
    #[must_use]
    pub const fn space(&self) -> Option<u64> {
        match &self.0 {
            Whose::App(space, _) | Whose::Database(space) => Some(*space),
            Whose::Node => None,
        }
    }

    /// The name of the app, [`Owner::DATABASE`] or [`Owner::NODE`].
    #[must_use]
    pub fn name(&self) -> &str {
        match &self.0 {
            Whose::App(_, app) => app,
            Whose::Database(_) => Self::DATABASE,
            Whose::Node => Self::NODE,
        }
    }

    /// The folder of its files, in `dir`.
    pub(crate) fn folder(&self, dir: &Path) -> PathBuf {
        let space = self.space().map(|space| space.to_string());
        let within = space.map_or_else(|| dir.to_owned(), |space| dir.join(space));
        within.join(self.name())
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::Owner;

    #[test]
    fn a_name_leads_out_of_no_folder() {
        for name in ["", "..", "a/b", "A", "a.b", "a\\b", "a_b"] {
            assert_eq!(Owner::new(1, name), None, "{name}");
        }
        let owner = Owner::new(7, "shop-2").unwrap();
        assert_eq!((owner.space(), owner.name()), (Some(7), "shop-2"));
        assert_eq!(owner.folder(Path::new("logs")), Path::new("logs/7/shop-2"));
        assert_eq!(Owner::within(7, "shop-2"), Some(owner));
    }

    #[test]
    fn a_database_has_a_folder_of_its_own() {
        let owner = Owner::database(7);
        assert_eq!((owner.space(), owner.name()), (Some(7), "@database"));
        let folder = owner.folder(Path::new("logs"));
        assert_eq!(folder, Path::new("logs/7/@database"));
        assert_eq!(Owner::new(7, "@database"), None, "no app is called that");
        assert_eq!(Owner::within(7, "@database"), Some(owner));
    }

    #[test]
    fn a_node_is_of_no_space() {
        let owner = Owner::node();
        assert_eq!((owner.space(), owner.name()), (None, "@node"));
        assert_eq!(owner.folder(Path::new("logs")), Path::new("logs/@node"));
        assert_eq!(Owner::within(7, "@node"), None);
    }
}
