//! The secret that makes whoever holds it an operator, once.

use std::fmt;
use std::io;
use std::str::FromStr;
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use sha2::{Digest as _, Sha256};

/// For how long an invitation is good, unless it is used before.
pub const LASTS: Duration = Duration::from_secs(10 * 60);

/// A secret of 32 random bytes, written in unpadded base64url. The node
/// keeps only its hash.
#[derive(Clone, PartialEq, Eq)]
pub struct Invitation([u8; 32]);

/// What was handed in is not of the form of an invitation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("an invitation is 32 bytes in unpadded base64url")]
#[non_exhaustive]
pub struct BadInvitation;

impl Invitation {
    /// A new one, that no one can guess.
    ///
    /// # Errors
    ///
    /// When the system has no randomness.
    pub(crate) fn draw() -> io::Result<Self> {
        let mut secret = [0_u8; 32];
        getrandom::fill(&mut secret).map_err(io::Error::other)?;
        Ok(Self(secret))
    }

    /// The name of the file that stands for it, of which nobody makes the
    /// secret again.
    pub(crate) fn hashed(&self) -> String {
        URL_SAFE_NO_PAD.encode(Sha256::digest(self.0))
    }
}

impl fmt::Display for Invitation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&URL_SAFE_NO_PAD.encode(self.0))
    }
}

/// Shows no secret: what is logged is read by others.
impl fmt::Debug for Invitation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Invitation").finish_non_exhaustive()
    }
}

impl FromStr for Invitation {
    type Err = BadInvitation;

    fn from_str(text: &str) -> Result<Self, BadInvitation> {
        let secret = URL_SAFE_NO_PAD.decode(text).map_err(|_| BadInvitation)?;
        secret.try_into().map(Self).map_err(|_| BadInvitation)
    }
}

#[cfg(test)]
mod tests {
    use super::{BadInvitation, Invitation};

    #[test]
    fn an_invitation_is_read_as_it_is_written() {
        let drawn = Invitation::draw().unwrap();
        let written = drawn.to_string();
        assert_eq!(written.parse(), Ok(drawn.clone()));
        assert_ne!(Invitation::draw().unwrap(), drawn, "random");
        for bad in ["", "AAAA", "not base64!", &format!("{written}A")] {
            assert_eq!(bad.parse::<Invitation>(), Err(BadInvitation), "{bad}");
        }
    }

    #[test]
    fn neither_its_file_nor_its_debug_output_tells_the_secret() {
        let drawn = Invitation::draw().unwrap();
        assert_ne!(drawn.hashed(), drawn.to_string());
        assert_eq!(drawn.hashed().len(), 43, "a whole hash");
        assert_eq!(format!("{drawn:?}"), "Invitation { .. }");
    }
}
