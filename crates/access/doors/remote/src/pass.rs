//! Who asks: what a client shows in the place of its key, which it sends to
//! nobody.
//!
//! A client draws 32 bytes, its token, and signs a grant with its key: that
//! whoever shows the token at a host is the client, until a moment at most
//! [`LONGEST`] ahead. It shows both the first time, and the token alone from
//! then on. A node that never saw the grant, as another behind the same name
//! or one that started again, says so, and is shown both once more. So a
//! client signs once an hour, and asks nothing before what it is there to ask.

use std::collections::{BTreeMap, HashMap};
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use hyper::header::{AUTHORIZATION, HeaderMap};
use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_crypto::{Principal, Signature, VerifyingKey};
use oleaph_storage::Deadline;
use parking_lot::Mutex;
use sha2::{Digest as _, Sha256};

/// The header that holds a grant, in unpadded base64url.
pub(crate) const GRANT: &str = "oleaph-grant";

/// What a client signs begins with, so that it signs nothing else by it.
const SIGNED: &[u8] = b"oleaph 2026-12 http client";

/// How far ahead a grant may end.
const LONGEST: Duration = Duration::from_secs(60 * 60);

/// How far the clock of a client may be ahead of the node's.
const AHEAD: Duration = Duration::from_secs(60);

/// How many tokens a node keeps in mind. The clients of the others show their
/// grants each time.
const MOST: usize = 1 << 16;

/// Why a request is nobody's.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub(crate) enum Unknown {
    /// It shows no token.
    #[error("the request shows no token: it is made by a client that `connect` returns")]
    Untold,
    /// Nobody granted the token anything here yet.
    #[error("the token came without its grant, or the grant ended")]
    Ungranted,
    /// The grant does not read, or was signed by another key, for another
    /// token, or for another host.
    #[error("the grant does not check out: is the host in the URL the one that the node is told?")]
    Forged,
    /// The grant ended, or ends later than any may.
    #[error("the grant ended, or is of a clock that is wrong")]
    Late,
    /// The node lets the client in by no `--client`.
    #[error("the node does not know the client's key: start it with `--client <key>`")]
    Stranger,
}

/// The digest of a token: what a node keeps of it.
type Hashed = [u8; 32];

/// What a client says of itself.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Grant {
    /// Whose key signed it.
    of: Principal,
    /// Until when.
    until: Deadline,
    signature: Signature,
}

impl Grant {
    fn read(bytes: &[u8]) -> Result<Self, DecodeError> {
        let mut reader = Reader::new(bytes);
        let of = Principal::from_bytes(reader.bytes()?).ok_or(DecodeError::Invalid)?;
        let until = Deadline::from_millis(reader.read()?);
        let signature = Signature::decode(&mut reader)?;
        if reader.remaining() > 0 {
            return Err(DecodeError::Invalid);
        }
        Ok(Self {
            of,
            until,
            signature,
        })
    }

    /// Whether `key` signed that `token` is the client's at `host`.
    fn is_signed_by(&self, key: &VerifyingKey, host: &str, token: &Hashed) -> bool {
        let mut signed = SIGNED.to_vec();
        if put_bytes(&mut signed, host.to_ascii_lowercase().as_bytes()).is_err() {
            return false;
        }
        signed.extend(token);
        signed.extend(self.until.millis().to_le_bytes());
        key.verify(&signed, &self.signature)
    }
}

/// What somebody shows who asks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Shown {
    token: Hashed,
    grant: Option<Vec<u8>>,
}

impl Shown {
    /// `token`, with `grant` if it came with one.
    pub(crate) fn new(token: &[u8], grant: Option<Vec<u8>>) -> Self {
        let token = Sha256::digest(token).into();
        Self { token, grant }
    }

    /// What a request with `headers` shows.
    ///
    /// # Errors
    ///
    /// [`Unknown::Untold`] when that is nothing.
    pub(crate) fn by(headers: &HeaderMap) -> Result<Self, Unknown> {
        let token = headers.get(AUTHORIZATION).and_then(|held| {
            let (scheme, token) = held.to_str().ok()?.split_once(' ')?;
            let token = scheme.eq_ignore_ascii_case("bearer").then_some(token)?;
            URL_SAFE_NO_PAD.decode(token.trim()).ok()
        });
        let grant = headers.get(GRANT).map(|held| {
            let grant = URL_SAFE_NO_PAD.decode(held.as_bytes());
            // What does not read is no grant of anybody's.
            grant.unwrap_or_default()
        });
        Ok(Self::new(&token.ok_or(Unknown::Untold)?, grant))
    }
}

/// What a token was granted.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Granted {
    host: Box<str>,
    until: Deadline,
}

/// The clients that a node lets in, and the tokens they show.
#[derive(Debug)]
pub(crate) struct Keeper {
    clients: BTreeMap<Principal, VerifyingKey>,
    granted: Mutex<HashMap<Hashed, Granted>>,
}

impl Keeper {
    /// One who lets in who holds any of the keys `clients`.
    pub(crate) fn of(clients: impl IntoIterator<Item = VerifyingKey>) -> Self {
        let clients = clients.into_iter();
        Self {
            clients: clients.map(|key| (Principal::of(&key), key)).collect(),
            granted: Mutex::default(),
        }
    }

    /// Lets in who asks at `host` and shows `shown`, at the moment `now`.
    ///
    /// # Errors
    ///
    /// Why they are not let in.
    pub(crate) fn admit(&self, shown: &Shown, host: &str, now: Deadline) -> Result<(), Unknown> {
        let known = self.granted.lock().get(&shown.token).cloned();
        if known.is_some_and(|known| *known.host == *host && now < known.until) {
            return Ok(());
        }
        let grant = shown.grant.as_deref().ok_or(Unknown::Ungranted)?;
        let grant = Grant::read(grant).map_err(|_| Unknown::Forged)?;
        if grant.until <= now || grant.until > now.after(LONGEST).after(AHEAD) {
            return Err(Unknown::Late);
        }
        let key = self.clients.get(&grant.of).ok_or(Unknown::Stranger)?;
        if !grant.is_signed_by(key, host, &shown.token) {
            return Err(Unknown::Forged);
        }
        let (host, until) = (host.into(), grant.until);
        self.keep(shown.token, Granted { host, until }, now);
        Ok(())
    }

    /// Keeps in mind that `token` was `granted`, if there is room `now`.
    fn keep(&self, token: Hashed, granted: Granted, now: Deadline) {
        let mut held = self.granted.lock();
        if held.len() >= MOST {
            held.retain(|_, kept| now < kept.until);
        }
        if held.len() < MOST {
            let _before = held.insert(token, granted);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use oleaph_codec::put_bytes;
    use oleaph_crypto::{KeyPurpose, NodeSecret, Principal};
    use oleaph_storage::Deadline;
    use sha2::{Digest as _, Sha256};

    use super::{Keeper, SIGNED, Shown, Unknown};

    const NOW: Deadline = Deadline::from_millis(1_798_761_600_000);
    const HOUR: Duration = Duration::from_secs(3600);

    fn secret(seed: u8) -> NodeSecret {
        NodeSecret::from_seed([seed; 32])
    }

    /// The grant of `token` that the client of `seed` signs for `host`.
    fn grant(seed: u8, token: &[u8], host: &str, until: Deadline) -> Vec<u8> {
        let key = secret(seed).signing_key(KeyPurpose::Transport);
        let mut signed = SIGNED.to_vec();
        put_bytes(&mut signed, host.as_bytes()).unwrap();
        signed.extend(Sha256::digest(token));
        signed.extend(until.millis().to_le_bytes());
        let mut grant = Vec::new();
        let of = Principal::of(&key.verifying_key());
        put_bytes(&mut grant, of.as_bytes()).unwrap();
        grant.extend(until.millis().to_le_bytes());
        key.sign(&signed).encode(&mut grant).unwrap();
        grant
    }

    fn keeper() -> Keeper {
        Keeper::of([secret(1).public_key(KeyPurpose::Transport)])
    }

    #[test]
    fn a_token_is_enough_once_its_grant_was_shown() {
        let keeper = keeper();
        let until = NOW.after(HOUR);
        let alone = Shown::new(b"t", None);
        let first = Shown::new(b"t", Some(grant(1, b"t", "db:80", until)));
        let at = |shown: &Shown, host, now| keeper.admit(shown, host, now);
        assert_eq!(at(&alone, "db:80", NOW), Err(Unknown::Ungranted));
        assert_eq!(at(&first, "db:80", NOW), Ok(()));
        assert_eq!(at(&alone, "db:80", NOW), Ok(()));
        assert_eq!(at(&alone, "other", NOW), Err(Unknown::Ungranted), "another");
        assert_eq!(at(&alone, "db:80", until), Err(Unknown::Ungranted), "over");
        assert_eq!(
            at(&Shown::new(b"u", None), "db:80", NOW),
            Err(Unknown::Ungranted)
        );
    }

    #[test]
    fn a_grant_is_for_one_token_at_one_host_by_a_client_for_an_hour() {
        let until = NOW.after(HOUR);
        let says = |grant: Vec<u8>| keeper().admit(&Shown::new(b"t", Some(grant)), "db", NOW);
        assert_eq!(says(grant(1, b"t", "db", until)), Ok(()));
        assert_eq!(says(grant(1, b"u", "db", until)), Err(Unknown::Forged));
        assert_eq!(says(grant(1, b"t", "evil", until)), Err(Unknown::Forged));
        assert_eq!(says(grant(2, b"t", "db", until)), Err(Unknown::Stranger));
        assert_eq!(says(grant(1, b"t", "db", NOW)), Err(Unknown::Late));
        let ahead = until.after(Duration::from_secs(60));
        assert_eq!(says(grant(1, b"t", "db", ahead)), Ok(()), "a clock ahead");
        let more = ahead.after(Duration::from_millis(1));
        assert_eq!(says(grant(1, b"t", "db", more)), Err(Unknown::Late));
        let long = [grant(1, b"t", "db", until), vec![0]].concat();
        assert_eq!(says(long), Err(Unknown::Forged), "more than a grant");
        assert_eq!(says(Vec::new()), Err(Unknown::Forged));
    }
}
