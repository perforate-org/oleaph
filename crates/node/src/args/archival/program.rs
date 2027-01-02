//! Taking a program that wrote an archive out of it.

use std::fs;
use std::io::{self, Write as _};
use std::path::PathBuf;

use oleaph_program::{Kept, Programs};
use oleaph_raft::Deadline;

use crate::args::UsageError;
use crate::args::archival::moment::Moment;
use crate::args::archival::{Opening, Place};

/// What `oleaph program` is to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fetching {
    from: Place,
    /// How the hash of the one that is asked for starts, if another than the
    /// last that ran here.
    sha256: Option<String>,
    /// The file to write it to: without one, all are shown.
    to: Option<PathBuf>,
}

impl Fetching {
    /// Reads the arguments after `program`.
    pub(in crate::args) fn parse(
        mut args: impl Iterator<Item = String>,
    ) -> Result<Self, UsageError> {
        let from = args.next().ok_or(UsageError::Missing("program"))?;
        let (mut opening, mut sha256, mut to) = (Opening::default(), None, None);
        while let Some(option) = args.next() {
            let mut value = |of| args.next().ok_or(UsageError::Missing(of));
            match option.as_str() {
                "--sha256" => sha256 = Some(value("--sha256")?),
                "--to" => to = Some(value("--to")?.into()),
                _ => opening.note(&option, value)?,
            }
        }
        if sha256.is_some() && to.is_none() {
            return Err(UsageError::Without("--sha256", "--to"));
        }
        Ok(Self {
            from: Place::of("program", from, &opening)?,
            sha256,
            to,
        })
    }

    /// Shows the programs in the archive, whichever release wrote it, or
    /// writes one to a new file: what it did, in words.
    ///
    /// # Errors
    ///
    /// When the archive cannot be read, has no such program, or the file is
    /// there or cannot be written.
    pub fn fetch(&self) -> io::Result<String> {
        let archive = self.from.open()?;
        let programs = Programs::of(archive.vault());
        let mut kept = programs.kept()?;
        let Some(to) = &self.to else {
            let shown: Vec<String> = kept.iter().map(shown).collect();
            return Ok(if shown.is_empty() {
                "no program is there".to_owned()
            } else {
                shown.join("\n")
            });
        };
        let start = self.sha256.as_deref();
        kept.retain(|kept| {
            start.map_or_else(
                || kept.runs_here(),
                |start| kept.sha256().starts_with(start),
            )
        });
        let none = || io::Error::new(io::ErrorKind::NotFound, "no such program is there");
        let last = kept.last().ok_or_else(none)?;
        let bytes = programs.take(last)?;
        let mut options = fs::OpenOptions::new();
        let _new = options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            let _mode = options.mode(0o755);
        }
        let mut file = options.open(to)?;
        file.write_all(&bytes)?;
        file.sync_all()?;
        let to = to.display();
        Ok(format!(
            "{to} is {last}, sha256 {}\n\
             whoever can write to the archive could have put it there. Before you run it, see that \
             it is the one that was released: gh attestation verify {to} --repo perforate-org/oleaph",
            last.sha256()
        ))
    }
}

/// What to show of `kept`.
fn shown(kept: &Kept) -> String {
    let used = Moment::at(Deadline::of(kept.used()));
    format!("{kept}, sha256 {}, last ran at {used}", kept.sha256())
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    use oleaph_program::Program;

    use super::*;

    /// Has all files below `folder` be of `then`.
    fn date(folder: &Path, then: SystemTime) {
        for entry in fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                date(&path, then);
            } else {
                let file = fs::File::options().write(true).open(path).unwrap();
                file.set_modified(then).unwrap();
            }
        }
    }

    fn fetched(line: &str) -> io::Result<String> {
        let args = line.split(' ').map(str::to_owned);
        Fetching::parse(args).map_err(io::Error::other)?.fetch()
    }

    //= docs/backup.md#restore-what-another-release-wrote
    //# Every release takes programs out, whichever put them there.
    #[test]
    fn a_program_comes_out_of_the_archive_that_another_release_wrote() {
        let root = tempfile::tempdir().unwrap();
        let (archive, new) = (root.path().join("archive"), root.path().join("new"));
        let (at, to) = (archive.display(), new.display());
        assert_eq!(fetched(&format!("{at}")).unwrap(), "no program is there");
        let files = oleaph_vault::Directory::new(archive.clone());
        for bytes in ["one", "two"] {
            let path = root.path().join(bytes);
            fs::write(&path, bytes).unwrap();
            let program = Program::at(&path).unwrap();
            Programs::of(&files).note(&program).unwrap();
            if bytes == "one" {
                date(&archive, UNIX_EPOCH + Duration::from_hours(1));
            }
        }
        oleaph_vault::Vault::put(&files, "release", "7.7.0", b"").unwrap();

        let listed = fetched(&format!("{at}")).unwrap();
        assert_eq!(listed.lines().count(), 2, "{listed}");
        let hash = "7692c3ad3540bb803c020b3aee66cd8887123234ea0c6e7143c0add73ff431ed";
        assert!(
            listed.contains(&format!(", sha256 {hash}, last ran at 1970-01-01T01:00")),
            "{listed}"
        );

        let told = fetched(&format!("{at} --to {to}")).unwrap();
        assert!(
            told.contains(&format!("gh attestation verify {to} ")),
            "{told}"
        );
        assert_eq!(fs::read(&new).unwrap(), b"two");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = fs::metadata(&new).unwrap().permissions().mode();
            assert_eq!(mode & 0o700, 0o700);
        }
        let again = fetched(&format!("{at} --to {to} --sha256 7692"));
        assert_eq!(again.unwrap_err().kind(), io::ErrorKind::AlreadyExists);
        fs::remove_file(&new).unwrap();
        let other = fetched(&format!("{at} --sha256 7692 --to {to}")).unwrap();
        assert!(other.contains(hash), "{other}");
        assert_eq!(fs::read(&new).unwrap(), b"one");
        let none = fetched(&format!("{at} --sha256 x --to {to}.x")).unwrap_err();
        assert_eq!(none.to_string(), "no such program is there");
    }
}
