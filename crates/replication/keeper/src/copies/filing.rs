//! Putting the files that a copy holds back in a vault.

use std::io;
use std::sync::Arc;

use oleaph_client::ChunkName;
use oleaph_objects::{ETag, ObjectKey};
use oleaph_vault::Vault;

use crate::copies::{Fate, Source, Target};
use crate::page::{Laid, Object};
use crate::place::aside;
use crate::trouble::Trouble;

/// A copy of an archive being put in a vault.
#[derive(Debug)]
pub(super) struct Filing {
    pub vault: Arc<dyn Vault>,
    pub source: Arc<Source>,
}

impl Target for Filing {
    async fn object(&self, key: &ObjectKey, object: &Object) -> Result<Fate, Trouble> {
        let (folder, name) = file(key)?;
        let (vault, source) = (Arc::clone(&self.vault), Arc::clone(&self.source));
        let (size, etag) = (object.size, object.etag);
        let chunks: Vec<ChunkName> = match &object.laid {
            Laid::Whole(chunks) => chunks.clone(),
            Laid::Parts(parts) => parts.iter().flat_map(|(_, it)| it).copied().collect(),
        };
        let is_it =
            move |there: &[u8]| u64::try_from(there.len()) == Ok(size) && ETag::of(there) == etag;
        let put = move || {
            match vault.get(&folder, &name)? {
                Some(there) if is_it(&there) => return Ok(Fate::There),
                Some(_) => return Ok(Fate::Differs),
                None => {}
            }
            let mut bytes = Vec::new();
            for chunk in &chunks {
                match source.chunk(chunk)? {
                    Some(chunk) => bytes.extend(chunk),
                    None => return Ok(Fate::Lacks),
                }
            }
            vault.put(&folder, &name, &bytes)?;
            Ok::<_, io::Error>(Fate::Put)
        };
        Ok(aside(put).await??)
    }
}

/// The folder and the name of the file that is the object at `key`.
///
/// A page says what the keys are, which whoever could seal one chose: none
/// leads out of the vault.
fn file(key: &ObjectKey) -> io::Result<(String, String)> {
    let key = key.as_str();
    let leads_out = |part: &str| matches!(part, "" | "." | "..") || part.contains(['\\', '\0']);
    match key.rsplit_once('/') {
        Some((folder, name)) if !key.split('/').any(leads_out) => {
            Ok((folder.to_owned(), name.to_owned()))
        }
        _ => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{key} is no file of an archive"),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::file;

    #[test]
    fn no_file_lies_outside_of_its_archive() {
        let named = |key: &str| file(&key.parse().unwrap()).ok();
        let inside = |folder: &str, name: &str| Some((folder.to_owned(), name.to_owned()));
        assert_eq!(named("log/1"), inside("log", "1"));
        assert_eq!(named("base/1/..2"), inside("base/1", "..2"));
        for outside in [
            "log",
            "/log",
            "log/",
            "a//b",
            "../a",
            "a/../b",
            "a/..",
            "./a",
            "a/b\\..\\c",
            "a/b\0",
        ] {
            assert_eq!(named(outside), None, "{outside}");
        }
    }
}
