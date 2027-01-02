//! What an answer is made of besides the request and the model.

use std::time::{SystemTime, UNIX_EPOCH};

use data_encoding::HEXLOWER;
use hyper::http::request::Parts;
use oleaph_canon::Seed;
use sha2::{Digest as _, Sha256};

use crate::fault::Fault;

/// The header by which Oleaph says what an answer is made of, so that every
/// server that it asks gives the same one: `<seconds since 1970>-<64 digits>`.
/// The digits are random.
pub(crate) const ASKED: &str = "oleaph-asked";

/// The moment and the random value that an answer is made of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Origin {
    /// In seconds since 1970.
    at: u64,
    drawn: [u8; 32],
}

impl Origin {
    /// That of an answer begun now.
    ///
    /// # Errors
    ///
    /// If the system gives nothing random.
    pub(crate) fn now() -> Result<Self, Fault> {
        let mut drawn = [0; 32];
        getrandom::fill(&mut drawn).map_err(|why| Fault::broken(&why))?;
        let now = SystemTime::now().duration_since(UNIX_EPOCH);
        let at = now.map_or(0, |now| now.as_secs());
        Ok(Self { at, drawn })
    }

    /// The one that a request says in [`ASKED`], if it does.
    ///
    /// # Errors
    ///
    /// If it is none.
    pub(crate) fn of(parts: &Parts) -> Result<Option<Self>, Fault> {
        let Some(said) = parts.headers.get(ASKED) else {
            return Ok(None);
        };
        let read = said.to_str().ok().and_then(Self::read);
        let wrong = || Fault::wrong(format!("{ASKED} is <seconds since 1970>-<64 digits>"));
        read.map(Some).ok_or_else(wrong)
    }

    fn read(text: &str) -> Option<Self> {
        let (at, drawn) = text.split_once('-')?;
        let drawn = HEXLOWER.decode(drawn.as_bytes()).ok()?;
        Some(Self {
            at: at.parse().ok()?,
            drawn: drawn.try_into().ok()?,
        })
    }

    /// When the answer was begun, in seconds since 1970.
    pub(crate) const fn at(&self) -> u64 {
        self.at
    }

    /// What tells the answer from others.
    pub(crate) fn id(&self) -> String {
        let whole = self.hash("id");
        HEXLOWER.encode(whole.first_chunk::<12>().unwrap_or(&[0; 12]))
    }

    /// What its tokens are picked with. The id tells nothing of it.
    pub(crate) fn seed(&self) -> Seed {
        self.hash("seed")
    }

    fn hash(&self, of: &str) -> [u8; 32] {
        let whole = Sha256::new_with_prefix(of).chain_update(self.drawn);
        whole.finalize().into()
    }
}

#[cfg(test)]
mod tests {
    use super::Origin;

    #[test]
    fn an_origin_reads_as_it_is_said() {
        let drawn = "0f".repeat(32);
        let origin = Origin::read(&format!("7-{drawn}"));
        assert_eq!(
            origin,
            Some(Origin {
                at: 7,
                drawn: [15; 32]
            })
        );
        let of = |at: u8, byte: u8| {
            let digits = format!("{byte:02x}").repeat(32);
            Origin::read(&format!("{at}-{digits}")).unwrap().seed()
        };
        assert_eq!(of(7, 15), of(8, 15));
        assert_ne!(of(7, 15), of(7, 16));
        for wrong in [drawn.clone(), format!("x-{drawn}"), format!("7-{drawn}00")] {
            assert_eq!(Origin::read(&wrong), None, "{wrong}");
        }
    }
}
