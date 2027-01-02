//! Whom a server lets Redis clients in as, and what it goes by while that
//! changes in its files.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use futures_util::future::OptionFuture;
use oleaph_passes::Passwords;
use oleaph_resp::{Guard, Guests, Known};

use super::certified::{Certified, looking};
use crate::args::{Guarding, LetIn};

/// The guard of a Redis door, and what renews it.
pub(crate) fn guarded(
    guarding: &Guarding,
    spaces: impl IntoIterator<Item = (u32, String)>,
) -> io::Result<(Guard, Renewing)> {
    let certified = guarding
        .certificate()
        .map(|certificate| Certified::of(certificate.clone(), ("Redis", &[])))
        .transpose()?;
    let (guests, listed) = match guarding.let_in() {
        LetIn::Anyone => (Guests::Anyone, None),
        LetIn::Known { writers, passwords } => {
            let known = Known::of(spaces).and(writers.clone());
            let listed = passwords.as_ref();
            let listed = listed.map(|path| Listed::of(path.clone(), known.clone()));
            (Guests::Known(known), listed.transpose()?)
        }
    };
    let tls = certified.as_ref().map(|certified| certified.tls().clone());
    Ok((Guard::new(guests, tls), Renewing { certified, listed }))
}

/// What a guard goes by, which others may replace.
pub(crate) struct Renewing {
    certified: Option<Certified>,
    listed: Option<Listed>,
}

impl Renewing {
    /// Has the guard go by what its files hold, for good.
    pub(crate) async fn renew(self) {
        let certified = OptionFuture::from(self.certified.map(Certified::renew));
        let listed = OptionFuture::from(self.listed.map(Listed::renew));
        let _never = tokio::join!(certified, listed, std::future::pending::<()>());
    }
}

/// The file of the passwords.
struct Listed {
    path: PathBuf,
    /// What it held last.
    held: String,
    known: Known,
}

/// What the file at `path` holds.
fn told(path: &Path) -> io::Result<String> {
    let told =
        |error: io::Error| io::Error::new(error.kind(), format!("{}: {error}", path.display()));
    fs::read_to_string(path).map_err(told)
}

impl Listed {
    /// Has `known` know those that the file at `path` lists.
    fn of(path: PathBuf, known: Known) -> io::Result<Self> {
        let listed = Self {
            held: told(&path)?,
            path,
            known,
        };
        listed.take()?;
        Ok(listed)
    }

    /// Takes the passwords that it holds.
    fn take(&self) -> io::Result<()> {
        let passwords: Passwords = self
            .held
            .parse()
            .map_err(|error| io::Error::other(format!("{}: {error}", self.path.display())))?;
        self.known.renew(passwords);
        Ok(())
    }

    async fn renew(mut self) {
        looking(|| self.look(), "the passwords for Redis stay as they were").await;
    }

    /// Takes what the file holds if it is new.
    fn look(&mut self) -> io::Result<()> {
        match told(&self.path) {
            Ok(held) if held != self.held => {
                self.held = held;
                self.take()
            }
            // One that is being replaced may not be there for a moment.
            Ok(_) | Err(_) => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use oleaph_passes::Password;
    use oleaph_resp::Known;

    use super::Listed;

    #[test]
    fn what_is_of_no_use_is_told_once_and_what_is_not_there_never() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("passwords");
        let known = || Known::of([(0, "default".to_owned())]);
        let missing = Listed::of(path.clone(), known()).map(drop).unwrap_err();
        assert!(missing.to_string().contains("passwords"), "{missing}");
        fs::write(&path, "shop default write no-digest").unwrap();
        let wrong = Listed::of(path.clone(), known()).map(drop).unwrap_err();
        assert!(wrong.to_string().contains("line 1"), "{wrong}");

        let line = |name| {
            let digest = Password::from(b"one".to_vec()).digest();
            format!("{name} default write {digest}\n")
        };
        fs::write(&path, line("shop")).unwrap();
        let mut listed = Listed::of(path.clone(), known()).unwrap();
        listed.look().unwrap();
        fs::write(&path, format!("{}x", line("shop"))).unwrap();
        let later = listed.look().unwrap_err();
        assert!(later.to_string().contains("line 2"), "{later}");
        listed.look().unwrap();
        fs::remove_file(&path).unwrap();
        listed.look().unwrap();
        fs::write(&path, line("other")).unwrap();
        listed.look().unwrap();
    }
}
