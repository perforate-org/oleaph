//! Whose logs they are, and the folder they lie in.

use std::path::{Path, PathBuf};

/// An app of a space, which logs are kept for.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Owner {
    space: u64,
    app: Box<str>,
}

impl Owner {
    /// The app `app` of the space with the id `space`; `None` when `app` is
    /// not made of lowercase letters, digits and hyphens alone, as the name
    /// of an app is: it names a folder.
    #[must_use]
    pub fn new(space: u64, app: &str) -> Option<Self> {
        let allowed = |byte: u8| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-';
        let named = !app.is_empty() && app.bytes().all(allowed);
        named.then(|| Self {
            space,
            app: app.into(),
        })
    }

    /// The id of its space.
    #[must_use]
    pub const fn space(&self) -> u64 {
        self.space
    }

    /// The name of the app.
    #[must_use]
    pub fn app(&self) -> &str {
        &self.app
    }

    /// The folder of its files, in `dir`.
    pub(crate) fn folder(&self, dir: &Path) -> PathBuf {
        dir.join(self.space.to_string()).join(&*self.app)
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
        assert_eq!((owner.space(), owner.app()), (7, "shop-2"));
        assert_eq!(owner.folder(Path::new("logs")), Path::new("logs/7/shop-2"));
    }
}
