//! A key kept offline that gives back the keys that seal an archive.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::str::FromStr as _;

use oleaph_seal::{COPIES, RecoveryKey, Split, Unsplit};
use zeroize::Zeroizing;

use crate::args::UsageError;

use super::{Opening, Place, key};

/// A recovery key to make.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Making {
    /// Where the key goes, or the start of the names its shares go to.
    path: PathBuf,
    /// The file of the keys it is to give back.
    seal: PathBuf,
    split: Option<Split>,
}

/// A file of keys to bring back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Recovering {
    from: Place,
    /// The files of the recovery key, or of shares of it: one at least.
    with: Vec<PathBuf>,
    to: PathBuf,
}

impl Making {
    /// Reads the arguments after `recovery`.
    pub(in crate::args) fn parse(
        mut args: impl Iterator<Item = String>,
    ) -> Result<Self, UsageError> {
        let path = args.next().ok_or(UsageError::Missing("recovery"))?.into();
        let (mut seal, mut split) = (None, None);
        while let Some(option) = args.next() {
            let mut value = |of| args.next().ok_or(UsageError::Missing(of));
            match option.as_str() {
                "--archive-seal" => seal = Some(value("--archive-seal")?.into()),
                "--split" => {
                    let text = value("--split")?;
                    let read = Split::from_str(&text).map_err(|Unsplit { .. }| UsageError::Value {
                        option: "--split",
                        value: text,
                    });
                    split = Some(read?);
                }
                _ => return Err(UsageError::Option(option)),
            }
        }
        let seal = seal.ok_or(UsageError::Without("recovery", "--archive-seal"))?;
        Ok(Self { path, seal, split })
    }

    /// Makes the key, and has the nodes that seal with the file it names
    /// leave copies of their keys for it: what is to be done with it, in
    /// words.
    ///
    /// # Errors
    ///
    /// When a file is there already, or cannot be written, or the file of
    /// the keys does not read, or the system has no randomness.
    pub fn make(&self) -> io::Result<String> {
        let _keys = key::read(&self.seal)?;
        let recovery = RecoveryKey::new().map_err(io::Error::other)?;
        let texts = match self.split {
            None => vec![(
                self.path.clone(),
                recovery.whole().map_err(io::Error::other)?,
            )],
            Some(split) => (1..)
                .map(|number: u8| {
                    let mut path = self.path.clone().into_os_string();
                    path.push(format!(".{number}"));
                    path.into()
                })
                .zip(recovery.shares(split).map_err(io::Error::other)?)
                .collect(),
        };
        for (path, text) in &texts {
            key::create(path, text)?;
        }
        key::append(&self.seal, &recovery.line().map_err(io::Error::other)?)?;
        let seal = self.seal.display();
        let shown: Vec<String> = texts
            .iter()
            .map(|(path, _)| path.display().to_string())
            .collect();
        let kept = if self.split.is_some() {
            "give each to someone else, or put each at another place"
        } else {
            "print it, or keep it on a device that stays offline"
        };
        Ok(format!(
            "the recovery key is in {}\n\
             1. {kept}, and remove it from this machine\n\
             2. give {seal} to every node again, and restart each\n\
             3. try it once the nodes have archived, and again every few months: \
             `oleaph recover` writes the keys of the archive to a file",
            shown.join(", ")
        ))
    }
}

impl Recovering {
    /// Reads the arguments after `recover`.
    pub(in crate::args) fn parse(
        mut args: impl Iterator<Item = String>,
    ) -> Result<Self, UsageError> {
        let from = args.next().ok_or(UsageError::Missing("recover"))?;
        let (mut opening, mut with, mut to) = (Opening::default(), Vec::new(), None);
        while let Some(option) = args.next() {
            let mut value = |of| args.next().ok_or(UsageError::Missing(of));
            match option.as_str() {
                "--archive-keys" => opening.note(&option, value)?,
                "--recovery" => with.push(value("--recovery")?.into()),
                "--to" => to = Some(value("--to")?.into()),
                _ => return Err(UsageError::Option(option)),
            }
        }
        if with.is_empty() {
            return Err(UsageError::Missing("--recovery"));
        }
        Ok(Self {
            from: Place::of("recover", from, &opening)?,
            with,
            to: to.ok_or(UsageError::Missing("--to"))?,
        })
    }

    /// Writes the keys that seal the archive to a new file, the one that
    /// was left last first: what it did, in words.
    ///
    /// # Errors
    ///
    /// When the recovery key does not read, or none of the archive's keys
    /// was left for it, or a file cannot be read or written.
    pub fn recover(&self) -> io::Result<String> {
        let recovery = self.key()?;
        let archive = self.from.open()?;
        let vault = archive.vault();
        let mut copies = vault.dated(COPIES)?;
        copies.sort_by(|(_, one), (_, other)| other.cmp(one));
        let mut lines = Vec::new();
        for (name, _) in &copies {
            let sealed = vault.get(COPIES, name)?.unwrap_or_default();
            // One that does not open is another key's, or not from a node.
            if let Ok(line) = recovery.open(name, &sealed) {
                lines.push(line);
            }
        }
        let count = lines.len();
        if count == 0 {
            return Err(io::Error::other(format!(
                "of {} copies of keys there, this recovery key opens none",
                copies.len()
            )));
        }
        lines.push(recovery.line().map_err(io::Error::other)?);
        let lines: Vec<&str> = lines.iter().map(|line| line.as_str()).collect();
        key::create(&self.to, &Zeroizing::new(lines.join("\n")))?;
        Ok(format!(
            "{count} of {} copies opened: the keys are in {}\n\
             give it as --archive-seal, such as to `oleaph archive` to try it",
            copies.len(),
            self.to.display()
        ))
    }

    /// The recovery key that the files give.
    fn key(&self) -> io::Result<RecoveryKey> {
        let texts = self.with.iter().map(|path| read(path));
        let texts = texts.collect::<io::Result<Vec<_>>>()?;
        RecoveryKey::read(texts.iter().map(|text| text.as_str())).map_err(io::Error::other)
    }
}

fn read(path: &Path) -> io::Result<Zeroizing<String>> {
    let text = fs::read_to_string(path);
    text.map(Zeroizing::new)
        .map_err(|error| io::Error::other(format!("{}: {error}", path.display())))
}

#[cfg(test)]
mod tests {
    use std::fs;

    use oleaph_raft::Vault as _;

    use super::super::{Place, key, sealed};
    use super::{COPIES, Making, Recovering};

    //= docs/backup.md#a-recovery-key
    //# It stays valid when the sealing keys change.
    //= docs/backup.md#a-recovery-key
    //# If the key file is lost, get it back from the archive.
    #[test]
    fn the_keys_come_back_from_the_archive_with_enough_shares() {
        let dir = tempfile::tempdir().unwrap();
        let [seal, safe, archive, to] =
            ["seal", "safe", "archive", "to"].map(|name| dir.path().join(name));
        drop(key::add(&seal).unwrap());
        let place = Place::Directory(archive);
        let put = |name| {
            let vault = sealed(&place, &seal).unwrap();
            vault.put("log", name, b"it").unwrap();
        };
        let recover = |with: &[&str]| {
            let with = with.iter().map(|name| dir.path().join(name)).collect();
            let (from, to) = (place.clone(), to.clone());
            Recovering { from, with, to }.recover()
        };
        put("1");
        let making = Making {
            path: safe.clone(),
            seal: seal.clone(),
            split: Some("2/3".parse().unwrap()),
        };
        let told = making.make().unwrap();
        assert!(told.contains("safe.3") && !told.contains("safe.4"));
        assert!(!safe.exists(), "only in shares");
        assert!(making.make().is_err(), "never over another");
        let none = recover(&["safe.1", "safe.3"]).unwrap_err();
        assert!(none.to_string().contains("of 0 copies"), "{none}");

        put("2");
        drop(key::add(&seal).unwrap());
        put("3");
        let holds = sealed(&place, &seal).unwrap().names("").unwrap();
        assert_eq!(holds, ["log"], "the copies are not of the archive");
        let bare = place.open().unwrap();
        let [one, _] = &bare.vault().names(COPIES).unwrap()[..] else {
            panic!("a copy of each key, once");
        };
        // Whoever keeps the archive leaves something of their own.
        bare.vault()
            .put(COPIES, &format!("{one}0"), b"forged")
            .unwrap();
        let few = recover(&["safe.2"]).unwrap_err().to_string();
        assert!(few.contains("2 are needed"), "{few}");
        let back = recover(&["safe.3", "safe.1"]).unwrap();
        assert!(back.starts_with("2 of 3 copies"), "{back}");
        assert!(
            recover(&["safe.3", "safe.1"]).is_err(),
            "never over another"
        );

        let mut kept: Vec<String> = [&seal, &to]
            .map(|path| {
                let text = fs::read_to_string(path).unwrap();
                let mut lines: Vec<&str> = text.lines().filter(|line| !line.is_empty()).collect();
                lines.sort_unstable();
                lines.join("\n")
            })
            .into();
        assert_eq!(
            kept.pop(),
            kept.pop(),
            "the same keys, for the same recovery"
        );
        let opened = sealed(&place, &to).unwrap();
        assert_eq!(opened.get("log", "1").unwrap().unwrap(), b"it");
    }
}
