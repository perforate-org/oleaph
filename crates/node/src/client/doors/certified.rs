//! A certificate that others replace while the node runs.

use std::io;
use std::time::Duration;

use oleaph_tls::{Spoken, Tls};

use crate::args::{Certificate, Held};
use crate::complaints::complain;

/// How often the files of a certificate are looked at.
const LOOK_AT_FILES_EVERY: Duration = Duration::from_secs(10);

/// A certificate that is renewed when its files are.
pub(super) struct Certified {
    certificate: Certificate,
    /// What the files held last.
    held: Held,
    tls: Tls,
    /// Which clients it is for.
    whose: &'static str,
}

impl Certified {
    /// `certificate`, for the clients of `whose` kind, with whom what is
    /// `spoken` goes over it.
    pub(super) fn of(
        certificate: Certificate,
        (whose, spoken): (&'static str, &[Spoken]),
    ) -> io::Result<Self> {
        let held = certificate.held()?;
        let tls = held.tls(spoken)?;
        Ok(Self {
            certificate,
            held,
            tls,
            whose,
        })
    }

    /// How to encrypt with it, whichever it is by then.
    pub(super) const fn tls(&self) -> &Tls {
        &self.tls
    }

    /// Looks at the files every [`LOOK_AT_FILES_EVERY`], for good.
    pub(super) async fn renew(mut self) {
        let stays = format!("the certificate for {} stays as it was", self.whose);
        looking(|| self.look(), &stays).await;
    }

    /// Goes by what the files hold now, if that is new. That it is of no use
    /// is said once: whoever replaces the two may not be done yet.
    fn look(&mut self) -> io::Result<()> {
        let held = match self.certificate.held() {
            Ok(held) if held != self.held => held,
            // One that is being replaced may not be there for a moment.
            Ok(_) | Err(_) => return Ok(()),
        };
        let renewed = held.renew(&self.tls);
        self.held = held;
        renewed
    }
}

/// Takes what is new in files as `look` does, every [`LOOK_AT_FILES_EVERY`] and
/// for good. When that is of no use, it tells the operator what then `stays`.
pub(super) async fn looking(mut look: impl FnMut() -> io::Result<()>, stays: &str) {
    let mut every = tokio::time::interval(LOOK_AT_FILES_EVERY);
    loop {
        let _at = every.tick().await;
        if let Err(error) = look() {
            // Nothing is left to tell when the node cannot write either.
            drop(complain(&format!("{stays}: {error}")).await);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use rcgen::generate_simple_self_signed;

    use super::{Certificate, Certified};

    //= docs/https.md#https
    //# so replacing them needs no restart
    #[test]
    fn a_certificate_of_no_use_is_told_once() {
        let dir = tempfile::tempdir().unwrap();
        let [chain, key] = ["cert.pem", "key.pem"].map(|name| dir.path().join(name));
        let made = generate_simple_self_signed(["localhost".to_owned()]).unwrap();
        fs::write(&chain, made.cert.pem()).unwrap();
        fs::write(&key, made.signing_key.serialize_pem()).unwrap();
        let mut certified =
            Certified::of(Certificate::new(chain.clone(), key), ("HTTP", &[])).unwrap();
        assert!(certified.look().is_ok(), "nothing is new");
        fs::write(&chain, "none").unwrap();
        assert!(certified.look().is_err());
        assert!(certified.look().is_ok(), "it is no news");
        fs::remove_file(&chain).unwrap();
        assert!(certified.look().is_ok(), "it is being replaced");
        fs::write(&chain, made.cert.pem()).unwrap();
        assert!(certified.look().is_ok(), "it is back");
    }
}
