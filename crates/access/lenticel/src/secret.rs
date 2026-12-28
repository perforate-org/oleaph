//! What a daemon alone knows.

use std::fmt::{self, Write as _};

use oleaph_client::{Direct, Error, Shards};
use oleaph_crypto::{Algorithm, SigningKey};
use oleaph_storage::{Answer, Ends, Lives, Op, Script, When};

use crate::plot::OleaphPlot;

/// The derivation context of [`Secret::key`]. Fixed forever: another makes
/// the daemon someone else.
const CALLER: &str = "oleaph 2026-12 daemon caller key";

/// What a daemon has in place of a token of a chat service, and signs with:
/// the same on every machine that runs it, and unknown to all that may not
/// read its space.
#[derive(Clone, PartialEq, Eq)]
pub struct Secret(String);

impl Secret {
    /// Its letters.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The key that the daemon signs as itself with, where its word alone is
    /// taken: in a Byzantine fault tolerant space.
    #[must_use]
    pub fn key(&self) -> SigningKey {
        let seed = blake3::derive_key(CALLER, self.0.as_bytes());
        SigningKey::from_seed(Algorithm::MlDsa65Ed25519, seed)
    }

    /// Spells `drawn`, two letters for a byte.
    fn spelled(drawn: [u8; 32]) -> Self {
        Self(drawn.iter().fold(String::new(), |mut spelled, byte| {
            let _infallible = write!(spelled, "{byte:02x}");
            spelled
        }))
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(..)")
    }
}

impl<S: Shards + Send + Sync + 'static> OleaphPlot<S> {
    /// The secret of the daemon. The first runner to ask makes it, of the
    /// random bytes `drawn`.
    ///
    /// # Errors
    ///
    /// When the shard does not answer, or holds something else there.
    pub async fn secret(&self, drawn: [u8; 32]) -> Result<Secret, Error> {
        let (shards, space, key) = self.secret_at();
        let direct = Direct::new(&*shards);
        if let Some(held) = direct.get(space, &key).await? {
            return read(held);
        }
        let secret = Secret::spelled(drawn);
        let made = Script::new().then(Op::Put {
            key,
            value: secret.0.clone().into_bytes(),
            when: When::Absent,
            lives: Lives::Ending(Ends::Never),
        });
        match direct.run(space, made).await?.pop() {
            Some(Answer::Value(Some(held))) => read(held),
            _ => Ok(secret),
        }
    }
}

fn read(held: Vec<u8>) -> Result<Secret, Error> {
    String::from_utf8(held)
        .map(Secret)
        .map_err(|_| Error::Failed("a daemon's secret is no text".to_owned()))
}

#[cfg(test)]
mod tests {
    use oleaph_crypto::Principal;

    use super::Secret;

    fn principal(drawn: u8) -> String {
        let key = Secret::spelled([drawn; 32]).key();
        Principal::of(&key.verifying_key()).to_string()
    }

    /// Spaces let the daemon in by it: it must never change.
    //= docs/daemons.md#apps-of-a-bft-space
    //# Every
    //# machine that runs the daemon signs as the same one
    #[test]
    fn a_daemon_signs_as_the_same_one_forever() {
        let first = "3begp-ee3g7-gcoga-wymxt-jcveg-ioysc-m2ja2-g7ppa-ford3-aurzw-zae";
        assert_eq!(principal(1), first);
        assert_ne!(principal(1), principal(2));
    }
}
