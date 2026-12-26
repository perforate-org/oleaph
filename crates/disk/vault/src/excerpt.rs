//! Some of the files of a vault, which say something together.

use std::collections::BTreeMap;
use std::io;

use crate::Vault;

/// Which of the files of a [`Vault`] whoever wants one thing of all that it
/// holds needs, by folder and name.
#[derive(Debug, Clone, Default)]
pub struct Excerpt(BTreeMap<(String, String), Stands>);

/// Whether the file of this name with these bytes is as it was put.
pub type Proof = fn(&str, &[u8]) -> bool;

/// How a file of an excerpt stands in its vault.
#[derive(Debug, Clone)]
enum Stands {
    /// It is put once: whatever has its name and is as it was put is as good.
    Once(Proof),
    /// It is put over again and again: these are the bytes it had.
    Had(Vec<u8>),
}

impl Excerpt {
    /// Adds the file `name` of `folder`, which is put once, and is as it was
    /// put when `proof` says so.
    pub fn add(&mut self, folder: &str, name: String, proof: Proof) {
        let _before = self
            .0
            .insert((folder.to_owned(), name), Stands::Once(proof));
    }

    /// Adds the file `name` of `folder`, which is put over again and again, as
    /// it was when it had `bytes`.
    pub fn add_as(&mut self, folder: &str, name: String, bytes: Vec<u8>) {
        let _before = self.0.insert((folder.to_owned(), name), Stands::Had(bytes));
    }

    /// The files, by folder and name, in order: with the bytes each had, if it
    /// is put over again and again.
    pub fn files(&self) -> impl Iterator<Item = (&str, &str, Option<&[u8]>)> {
        self.0.iter().map(|((folder, name), stands)| {
            let had = match stands {
                Stands::Once(_) => None,
                Stands::Had(bytes) => Some(bytes.as_slice()),
            };
            (folder.as_str(), name.as_str(), had)
        })
    }

    /// The bytes of its file `name` of `folder`, which `vault` holds.
    ///
    /// # Errors
    ///
    /// When it cannot be read, is gone or not as it was put, or is no file of
    /// this.
    pub fn read(&self, vault: &dyn Vault, folder: &str, name: &str) -> io::Result<Vec<u8>> {
        let place = || vault.place(folder, name);
        let gone = || io::Error::new(io::ErrorKind::NotFound, format!("{} is gone", place()));
        let at = (folder.to_owned(), name.to_owned());
        match self.0.get(&at).ok_or_else(gone)? {
            Stands::Had(bytes) => Ok(bytes.clone()),
            Stands::Once(proof) => {
                let bytes = vault.get(folder, name)?.ok_or_else(gone)?;
                if proof(name, &bytes) {
                    Ok(bytes)
                } else {
                    let damaged = format!("{} is damaged", place());
                    Err(io::Error::new(io::ErrorKind::InvalidData, damaged))
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io;

    use super::Excerpt;
    use crate::{Directory, Vault as _};

    #[test]
    fn an_excerpt_has_its_files_as_they_were_put() {
        let root = tempfile::tempdir().unwrap();
        let vault = Directory::new(root.path().to_owned());
        for (folder, name) in [("b", "once"), ("b", "bad"), ("a/c", "over")] {
            vault.put(folder, name, name.as_bytes()).unwrap();
        }
        let mut excerpt = Excerpt::default();
        let is_named = |name: &str, bytes: &[u8]| name.as_bytes() == bytes;
        for name in ["once", "bad", "gone"] {
            excerpt.add("b", name.to_owned(), is_named);
        }
        excerpt.add_as("a/c", "over".to_owned(), b"before".to_vec());
        vault.put("b", "bad", b"other").unwrap();
        let files: Vec<_> = excerpt.files().collect();
        let had = ("a/c", "over", Some(&b"before"[..]));
        let once = ["bad", "gone", "once"].map(|name| ("b", name, None));
        assert_eq!(files, [&[had][..], &once].concat());
        let read = |folder, name| excerpt.read(&vault, folder, name);
        assert_eq!(read("a/c", "over").unwrap(), b"before");
        assert_eq!(read("b", "once").unwrap(), b"once");
        let failed = |folder, name| {
            let error = read(folder, name).unwrap_err();
            assert!(error.to_string().contains(name), "{error}");
            error.kind()
        };
        assert_eq!(failed("b", "bad"), io::ErrorKind::InvalidData);
        assert_eq!(failed("b", "gone"), io::ErrorKind::NotFound);
        assert_eq!(failed("a", "over"), io::ErrorKind::NotFound, "none of it");
    }
}
