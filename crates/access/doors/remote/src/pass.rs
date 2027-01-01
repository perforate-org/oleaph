//! Who asks: what a client shows in the place of its key, which it sends to
//! nobody.
//!
//! A client draws 32 bytes, its token, and signs a grant with its key: that
//! whoever shows the token at a host is the client, until a moment at most
//! [`LONGEST`] ahead. It shows both the first time, and the token alone from
//! then on. A node that never saw the grant, as another behind the same name
//! or one that started again, says so, and is shown both once more. So a
//! client signs once an hour, and asks nothing before what it is there to ask.
//!
//! A user of a page does the same with the key that signs their requests to
//! apps, by the chain that lets it speak for them. A token is in the hands of
//! the page's scripts, as the key may not be, so theirs ends sooner: with the
//! signature of any other request ([`MOST_AHEAD`]).

use std::collections::{BTreeMap, HashMap};
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use hyper::header::{AUTHORIZATION, HeaderMap};
use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_crypto::{Chain, Principal, ResistantKey, Signature, Trust, VerifyingKey};
use oleaph_storage::{Deadline, MOST_AHEAD};
use parking_lot::Mutex;
use sha2::{Digest as _, Sha256};

/// The header that holds a grant, in unpadded base64url.
pub(crate) const GRANT: &str = "oleaph-grant";

/// What a client signs begins with, so that it signs nothing else by it.
const SIGNED: &[u8] = b"oleaph 2026-12 http client";

/// What a user signs begins with.
const SIGNED_IN: &[u8] = b"oleaph 2026-12 http user";

/// The tags of the grants of clients, and of users.
const CLIENT: u8 = 0;
const USER: u8 = 1;

/// How far ahead a grant may end.
const LONGEST: Duration = Duration::from_secs(60 * 60);

/// How far the clock of a client may be ahead of the node's.
pub(crate) const AHEAD: Duration = Duration::from_secs(60);

/// How many tokens a node keeps in mind. The clients of the others show their
/// grants each time.
const MOST: usize = 1 << 16;

/// Why a request is nobody's.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub(crate) enum Unknown {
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
    /// The key does not speak for the user.
    #[error("{0}")]
    Unspoken(oleaph_crypto::Broken),
    /// The node lets the client in by no `--client`.
    #[error("the node does not know the client's key: start it with `--client <key>`")]
    Stranger,
}

/// The digest of a token: what a node keeps of it.
type Hashed = [u8; 32];

/// Who says that they signed a grant.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Signing {
    /// The client whose key is of this principal.
    Client(Principal),
    /// The user whom the last key of the chain speaks for.
    User(Chain),
}

/// Who asks, once they showed it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Who {
    /// A program that the node lets in.
    Client,
    /// A user, until their grant ends.
    User(Principal, Deadline),
    /// Whoever showed nothing.
    Nobody,
}

/// What somebody says of themselves.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Grant {
    of: Signing,
    /// Until when.
    until: Deadline,
    signature: Signature,
}

impl Grant {
    fn read(bytes: &[u8]) -> Result<Self, DecodeError> {
        let mut reader = Reader::new(bytes);
        let of = match reader.read::<u8>()? {
            CLIENT => {
                let of = Principal::from_bytes(reader.bytes()?);
                Signing::Client(of.ok_or(DecodeError::Invalid)?)
            }
            USER => Signing::User(Chain::decode(&mut reader)?),
            other => return Err(DecodeError::Tag(other)),
        };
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

    /// Whether `key` signed that `token` is theirs at `host`.
    fn is_signed_by(&self, key: &VerifyingKey, host: &str, token: &Hashed) -> bool {
        let (mut signed, of) = match &self.of {
            Signing::Client(_) => (SIGNED.to_vec(), None),
            // Whoever reads the chain could have a key of theirs let the last
            // one speak for them too, and show the grant as their own.
            Signing::User(chain) => (SIGNED_IN.to_vec(), Some(chain.sender())),
        };
        let host = host.to_ascii_lowercase();
        let named = of.iter().map(Principal::as_bytes).chain([host.as_bytes()]);
        for name in named {
            if put_bytes(&mut signed, name).is_err() {
                return false;
            }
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

    /// What a request with `headers` shows, if that is anything.
    pub(crate) fn by(headers: &HeaderMap) -> Option<Self> {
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
        Some(Self::new(&token?, grant))
    }
}

/// What a token was granted.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Granted {
    host: Box<str>,
    until: Deadline,
    who: Who,
}

/// The tokens that were granted something, by their digests.
type Tokens = Mutex<HashMap<Hashed, Granted>>;

/// The clients that a node lets in, how it knows users, and the tokens that
/// both show.
#[derive(Debug)]
pub(crate) struct Keeper {
    clients: BTreeMap<Principal, ResistantKey>,
    trust: Trust,
    of_clients: Tokens,
    /// Apart, as anybody can make a key: they take no room from clients.
    of_users: Tokens,
}

impl Keeper {
    /// One who lets in who holds any of the keys `clients`, and the users whose
    /// keys speak for them as `trust` checks.
    pub(crate) fn of(clients: impl IntoIterator<Item = ResistantKey>, trust: Trust) -> Self {
        let clients = clients.into_iter();
        Self {
            clients: clients.map(|key| (Principal::of(key.key()), key)).collect(),
            trust,
            of_clients: Mutex::default(),
            of_users: Mutex::default(),
        }
    }

    /// Whether `key` is a client's.
    pub(crate) fn knows(&self, key: &VerifyingKey) -> bool {
        self.clients.contains_key(&Principal::of(key))
    }

    /// Who asks at `host` and shows `shown`, at the moment `now`.
    ///
    /// # Errors
    ///
    /// Why they are not let in.
    pub(crate) fn admit(&self, shown: &Shown, host: &str, now: Deadline) -> Result<Who, Unknown> {
        let known = |tokens: &Tokens| tokens.lock().get(&shown.token).cloned();
        let known = known(&self.of_clients).or_else(|| known(&self.of_users));
        if let Some(known) = known.filter(|known| *known.host == *host && now < known.until) {
            return Ok(known.who);
        }
        let grant = shown.grant.as_deref().ok_or(Unknown::Ungranted)?;
        let grant = Grant::read(grant).map_err(|_| Unknown::Forged)?;
        let until = grant.until;
        let longest = match grant.of {
            Signing::Client(_) => LONGEST,
            Signing::User(_) => MOST_AHEAD,
        };
        if until <= now || until > now.after(longest).after(AHEAD) {
            return Err(Unknown::Late);
        }
        let (key, who, tokens) = match &grant.of {
            Signing::Client(of) => {
                let key = self.clients.get(of).ok_or(Unknown::Stranger)?;
                (key.key(), Who::Client, &self.of_clients)
            }
            Signing::User(chain) => {
                // It speaks for them until then, and so does it now.
                let key = chain.session(until.nanos(), &self.trust);
                let key = key.map_err(Unknown::Unspoken)?;
                (key, Who::User(chain.sender(), until), &self.of_users)
            }
        };
        if !grant.is_signed_by(key, host, &shown.token) {
            return Err(Unknown::Forged);
        }
        let host = host.into();
        keep(tokens, (shown.token, Granted { host, until, who }), now);
        Ok(who)
    }
}

/// Keeps in mind among `tokens` that `token` was `granted`, if there is room
/// `now`.
fn keep(tokens: &Tokens, (token, granted): (Hashed, Granted), now: Deadline) {
    let mut held = tokens.lock();
    if held.len() >= MOST {
        held.retain(|_, kept| now < kept.until);
    }
    if held.len() < MOST {
        let _before = held.insert(token, granted);
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use oleaph_codec::put_bytes;
    use oleaph_crypto::{
        Chain, Delegation, KeyPurpose, NodeSecret, Principal, SignedDelegation, Trust,
    };
    use oleaph_storage::{Deadline, MOST_AHEAD};
    use sha2::{Digest as _, Sha256};

    use super::{CLIENT, Keeper, SIGNED, SIGNED_IN, Shown, USER, Unknown, Who};

    const NOW: Deadline = Deadline::from_millis(1_798_761_600_000);
    const HOUR: Duration = Duration::from_secs(3600);
    const TRUST: Trust = Trust::keys_only();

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
        let mut grant = vec![CLIENT];
        let of = Principal::of(&key.verifying_key());
        put_bytes(&mut grant, of.as_bytes()).unwrap();
        grant.extend(until.millis().to_le_bytes());
        key.sign(&signed).encode(&mut grant).unwrap();
        grant
    }

    fn keeper() -> Keeper {
        Keeper::of([secret(1).transport_key()], TRUST)
    }

    /// The grant of `token` that the user signs for `host` whose key is that of
    /// `seed`, and who they are.
    fn users(seed: u8, token: &[u8], host: &str, until: Deadline) -> (Principal, Vec<u8>) {
        let key = secret(seed).signing_key(KeyPurpose::Transport);
        let chain = Chain::direct(key.verifying_key());
        let mut signed = SIGNED_IN.to_vec();
        put_bytes(&mut signed, chain.sender().as_bytes()).unwrap();
        put_bytes(&mut signed, host.as_bytes()).unwrap();
        signed.extend(Sha256::digest(token));
        signed.extend(until.millis().to_le_bytes());
        let mut grant = vec![USER];
        chain.encode(&mut grant).unwrap();
        grant.extend(until.millis().to_le_bytes());
        key.sign(&signed).encode(&mut grant).unwrap();
        (chain.sender(), grant)
    }

    #[test]
    fn a_user_is_who_their_key_speaks_for_while_a_signed_request_would_stand() {
        let until = NOW.after(MOST_AHEAD);
        let keeper = keeper();
        let (ann, grant) = users(2, b"t", "db", until);
        let at = |shown: Option<Vec<u8>>, now| keeper.admit(&Shown::new(b"t", shown), "db", now);
        assert_eq!(at(Some(grant), NOW), Ok(Who::User(ann, until)));
        assert_eq!(at(None, NOW), Ok(Who::User(ann, until)), "from then on");
        assert_eq!(at(None, until), Err(Unknown::Ungranted), "over");
        // The key of a client makes no user of it, nor a user's a client.
        let (_, long) = users(1, b"t", "db", NOW.after(HOUR));
        assert_eq!(at(Some(long), NOW.after(HOUR / 2)), Err(Unknown::Late));
        let (_, mut other) = users(2, b"u", "db", until);
        assert_eq!(at(Some(other.clone()), until), Err(Unknown::Late));
        let fresh = |shown| self::keeper().admit(&Shown::new(b"t", Some(shown)), "db", NOW);
        assert_eq!(
            fresh(other.clone()),
            Err(Unknown::Forged),
            "of another token"
        );
        if let Some(tag) = other.first_mut() {
            *tag = 7;
        }
        assert_eq!(fresh(other), Err(Unknown::Forged), "of nobody");
    }

    /// A key may speak for more than one: who reads a grant shows it with no chain
    /// of their own.
    #[test]
    fn a_grant_is_of_whom_it_was_signed_for() {
        let until = NOW.after(MOST_AHEAD);
        let (_, grant) = users(2, b"t", "db", until);
        let key = |seed| secret(seed).signing_key(KeyPurpose::Transport);
        let (ann, eve) = (key(2), key(3));
        let speaks = Delegation::new(ann.verifying_key(), until.nanos());
        let mut stolen = vec![USER];
        let chain = Chain::new(
            eve.verifying_key(),
            vec![SignedDelegation::sign(&eve, speaks)],
        );
        chain.encode(&mut stolen).unwrap();
        let mut own = Vec::new();
        let direct = Chain::direct(ann.verifying_key());
        direct.encode(&mut own).unwrap();
        stolen.extend(grant.into_iter().skip(own.len() + 1));
        let shown = Shown::new(b"t", Some(stolen));
        assert_eq!(keeper().admit(&shown, "db", NOW), Err(Unknown::Forged));
    }

    #[test]
    fn a_token_is_enough_once_its_grant_was_shown() {
        let keeper = keeper();
        let until = NOW.after(HOUR);
        let alone = Shown::new(b"t", None);
        let first = Shown::new(b"t", Some(grant(1, b"t", "db:80", until)));
        let at = |shown: &Shown, host, now| keeper.admit(shown, host, now);
        assert_eq!(at(&alone, "db:80", NOW), Err(Unknown::Ungranted));
        assert_eq!(at(&first, "db:80", NOW), Ok(Who::Client));
        assert_eq!(at(&alone, "db:80", NOW), Ok(Who::Client));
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
        assert_eq!(says(grant(1, b"t", "db", until)), Ok(Who::Client));
        assert_eq!(says(grant(1, b"u", "db", until)), Err(Unknown::Forged));
        assert_eq!(says(grant(1, b"t", "evil", until)), Err(Unknown::Forged));
        assert_eq!(says(grant(2, b"t", "db", until)), Err(Unknown::Stranger));
        assert_eq!(says(grant(1, b"t", "db", NOW)), Err(Unknown::Late));
        let ahead = until.after(Duration::from_secs(60));
        assert_eq!(
            says(grant(1, b"t", "db", ahead)),
            Ok(Who::Client),
            "a clock ahead"
        );
        let more = ahead.after(Duration::from_millis(1));
        assert_eq!(says(grant(1, b"t", "db", more)), Err(Unknown::Late));
        let long = [grant(1, b"t", "db", until), vec![0]].concat();
        assert_eq!(says(long), Err(Unknown::Forged), "more than a grant");
        assert_eq!(says(Vec::new()), Err(Unknown::Forged));
    }
}
