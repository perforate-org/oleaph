//! The file of the keys that seal an archive.

use std::fs;
use std::io::{self, Write as _};
use std::path::Path;

use oleaph_seal::Keyring;
use zeroize::Zeroizing;

/// The keys in the file `path`.
pub(in crate::args) fn read(path: &Path) -> io::Result<Keyring> {
    let unread = |error: String| io::Error::other(format!("seal {}: {error}", path.display()));
    let text = fs::read_to_string(path).map_err(|error| unread(error.to_string()))?;
    text.parse().map_err(|error| unread(format!("{error}")))
}

/// Adds a new key at the end of the file `path`, or creates it: what is to be done with it, in words.
///
/// # Errors
///
/// When the file cannot be read or written or holds something else, or the
/// system has no randomness.
pub fn add(path: &Path) -> io::Result<String> {
    let path = std::path::absolute(path)?;
    let is_new = !path.try_exists()?;
    // Whether a recovery key is to give each key back.
    let has_recovery = !is_new && read(&path)?.copies().next().is_some();
    let line = oleaph_seal::new_key().map_err(io::Error::other)?;
    if is_new {
        create(&path, &line)?;
    } else {
        append(&path, &line)?;
    }
    let shown = path.display();
    if !is_new {
        return Ok(format!(
            "a new key is at the end of {shown}\n\
             1. give the file to every node, and restart each\n\
             2. move the new key to the front, and do so again\n\
             3. run `oleaph reseal` for an archive, and drop the old key once it says so\n\
             {}",
            if has_recovery {
                "the recovery key gives the new one back too, once a node has it"
            } else {
                "keep a copy of the new key too, away from the nodes and the archive"
            }
        ));
    }
    Ok(format!(
        "a new key is in {shown}\n\
         give the file to every node, as --archive-seal or --https-acme-seal\n\
         keep a copy away from the nodes and the archive: without it, nobody can read the archive\n\
         `oleaph recovery` makes a key to keep offline instead, whole or in shares"
    ))
}

/// Writes the secret `text` to the new file `path`, which only its owner
/// can read.
pub(in crate::args) fn create(path: &Path, text: &str) -> io::Result<()> {
    let path = std::path::absolute(path)?;
    let mut options = fs::OpenOptions::new();
    let _new = options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        let _private = options.mode(0o600);
    }
    let unmade = |error| io::Error::other(format!("{}: {error}", path.display()));
    let mut file = options.open(&path).map_err(unmade)?;
    file.write_all(text.as_bytes())?;
    file.write_all(b"\n")?;
    file.sync_all()?;
    path.parent().map_or(Ok(()), oleaph_wal::sync_dir)
}

/// Adds the line `text` at the end of the file `path`.
pub(super) fn append(path: &Path, text: &str) -> io::Result<()> {
    let mut file = fs::OpenOptions::new().append(true).open(path)?;
    // On a line of its own, whether the last one ended or not.
    let line = Zeroizing::new(["\n", text, "\n"].concat());
    file.write_all(line.as_bytes())?;
    file.sync_all()
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::{add, read};

    //= docs/backup.md#change-the-sealing-key
    //# It adds a new key at the end.
    #[test]
    fn a_new_key_goes_to_the_end_of_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("seal");
        assert!(read(&path).unwrap_err().to_string().contains("seal"));
        let told = add(&path).unwrap();
        assert!(told.contains("keep a copy") && !told.contains("reseal"));
        let first = fs::read_to_string(&path).unwrap();
        assert_eq!(first.len(), 65);
        assert!(!told.contains(first.trim()), "the key is not shown");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600, "owner only");
        }
        let sealed = read(&path).unwrap().seal("a", b"it").unwrap();

        fs::write(&path, first.trim()).unwrap();
        assert!(add(&path).unwrap().contains("reseal"));
        let both = fs::read_to_string(&path).unwrap();
        assert!(both.starts_with(&first), "still the first");
        assert_eq!(both.lines().filter(|line| line.len() == 64).count(), 2);
        let ring = read(&path).unwrap();
        assert!(ring.is_by_first("a", &sealed));

        fs::write(&path, "a secret of something else").unwrap();
        let refused = add(&path).unwrap_err().to_string();
        assert!(refused.contains("line 1") && !refused.contains("something"));
        let kept = fs::read_to_string(&path).unwrap();
        assert_eq!(kept, "a secret of something else");
    }
}
