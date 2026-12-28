//! A token: read, then checked.

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use oleaph_crypto::{Algorithm, Derived, Principal, ResistantKey, Signature, SigningKey, to_hex};
use serde::{Deserialize, Serialize};

use crate::claims::told;
use crate::word::{Ran, ran};
use crate::{Issuer, Job, ServiceKey, Untold, Work, job};

/// How long a token may be.
const LONGEST: usize = 16 * 1024;
/// How long the id a service gives a token may be.
const LONGEST_ID: usize = 128;

/// For how many seconds a token holds that a machine signs.
const LIFE: u64 = 10 * 60;
/// How many seconds a node's clock may be behind the machine's.
const BEHIND: u64 = 60;
/// For how many seconds a token may hold that a machine signed: a node keeps
/// its id for as long.
const LONGEST_LIFE: u64 = 60 * 60;

/// What the hash of a token's name is keyed by.
const CONTEXT: &str = "oleaph 2026-12 a job's token";

/// A token as it came. Nothing it says is known to be so: [`Token::check`]
/// tells.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Token {
    /// What is signed: the header and the claims, as they came.
    signed: String,
    /// What it says it is signed with.
    scheme: Scheme,
    /// The name of the key.
    key: String,
    claims: Vec<u8>,
    signature: Vec<u8>,
}

/// What a token is signed with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Scheme {
    /// RS256, as services do.
    Service,
    /// This, as a machine does with a key of its own.
    Own(Algorithm),
}

impl Scheme {
    /// The one that a header calls `name`.
    fn named(name: &str) -> Option<Self> {
        if name == "RS256" {
            return Some(Self::Service);
        }
        let known = Algorithm::ALL.into_iter().find(|it| it.name() == name);
        known.map(Self::Own)
    }
}

/// What a token says that a machine signed.
#[derive(Serialize, Deserialize)]
struct OwnClaims {
    iss: String,
    aud: String,
    jti: String,
    iat: u64,
    nbf: u64,
    exp: u64,
    repository: String,
    code: String,
    commit: String,
}

impl OwnClaims {
    /// The work that `claims` tell of, unless they do not say it or hold for
    /// too long.
    fn work(claims: &[u8]) -> Option<Work> {
        let claims: Self = told(claims)?;
        if claims.exp.saturating_sub(claims.nbf) > LONGEST_LIFE {
            return None;
        }
        Work::new(claims.repository, ran(&claims.code)?, claims.commit).ok()
    }
}

/// The text is no token.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Malformed {
    /// It is longer than any a service gives.
    #[error("a token too long")]
    TooLong,
    /// It is not three parts in base64url.
    #[error("not a signed JSON Web Token")]
    NoToken,
    /// Its header does not name a key for RS256 or one that Oleaph makes, or
    /// wants something heeded that is not known here.
    #[error("a token signed in a way that is not taken")]
    Scheme,
}

/// A token that is not believed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Untrusted {
    /// It names another key than the one it was checked with.
    #[error("a token that names another key")]
    OtherKey,
    /// The key did not sign it.
    #[error("a token that its key did not sign")]
    Forged,
    /// Another issuer gave it.
    #[error("a token of another issuer")]
    OtherIssuer,
    /// It does not say what every token says, or says it twice or in another
    /// way.
    #[error("a token whose claims do not read")]
    Claims,
    /// What it says of its job is not taken.
    #[error(transparent)]
    Job(#[from] Untold),
}

/// What a token's header says, of what is read.
#[derive(Deserialize)]
struct Header {
    alg: String,
    kid: String,
    /// What must be heeded: nothing that is known here.
    crit: Option<serde_json::Value>,
}

/// What every token says.
#[derive(Deserialize)]
struct Claims {
    iss: String,
    /// One audience: a list could name another's beside.
    aud: String,
    jti: String,
    iat: u64,
    nbf: u64,
    exp: u64,
}

/// Who says what of whoever brings a token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Says {
    /// A service, of its job.
    Job(Issuer, Job),
    /// A machine with a key of its own, of what it built.
    Machine(Principal, Work),
}

/// What a service says of a job, or a machine of itself, by a token that its
/// key signed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Vouched {
    says: Says,
    id: String,
    audience: String,
    issued: u64,
    from: u64,
    until: u64,
}

/// The bytes of a part, which has one spelling.
fn decoded(part: &str) -> Result<Vec<u8>, Malformed> {
    URL_SAFE_NO_PAD
        .decode(part)
        .map_err(|_other| Malformed::NoToken)
}

impl Token {
    /// Reads a token.
    ///
    /// # Errors
    ///
    /// When it is none, or signed in another way than services and machines
    /// with keys of their own do.
    pub fn read(text: &str) -> Result<Self, Malformed> {
        if text.len() > LONGEST {
            return Err(Malformed::TooLong);
        }
        let (signed, signature) = text.rsplit_once('.').ok_or(Malformed::NoToken)?;
        let (header, claims) = signed.split_once('.').ok_or(Malformed::NoToken)?;
        let claims = decoded(claims)?;
        let signature = decoded(signature)?;
        let header: Header =
            serde_json::from_slice(&decoded(header)?).map_err(|_other| Malformed::Scheme)?;
        let scheme = Scheme::named(&header.alg).filter(|_| header.crit.is_none());
        Ok(Self {
            signed: signed.to_owned(),
            scheme: scheme.ok_or(Malformed::Scheme)?,
            key: header.kid,
            claims,
            signature,
        })
    }

    /// The name of the key it says signed it.
    #[must_use]
    pub fn key_id(&self) -> &str {
        &self.key
    }

    /// What `issuer` says of a job, if its key `key` signed this.
    ///
    /// # Errors
    ///
    /// When it did not, or the token says it in a way that is not taken.
    pub fn check(&self, issuer: &Issuer, key: &ServiceKey) -> Result<Vouched, Untrusted> {
        if self.scheme != Scheme::Service || key.id() != self.key {
            return Err(Untrusted::OtherKey);
        }
        if !key.signed(self.signed.as_bytes(), &self.signature) {
            return Err(Untrusted::Forged);
        }
        self.told(issuer.url(), || {
            Ok(Says::Job(issuer.clone(), job::told(issuer, &self.claims)?))
        })
    }

    /// The text of one that the machine with the key `key` signs for the
    /// audience `audience`, of what it built: with the id `id`, at `now`.
    pub(crate) fn own(
        key: &SigningKey,
        work: &Work,
        audience: String,
        (id, now): ([u8; 16], u64),
    ) -> String {
        let principal = Principal::of(&key.verifying_key()).to_string();
        let header = serde_json::json!({
            "typ": "JWT", "alg": key.algorithm().name(), "kid": principal,
        });
        let claims = serde_json::json!(OwnClaims {
            iss: principal,
            aud: audience,
            jti: to_hex(&id),
            iat: now,
            nbf: now.saturating_sub(BEHIND),
            exp: now.saturating_add(LIFE),
            repository: work.repository().to_owned(),
            code: Ran::of(work.code()).to_string(),
            commit: work.commit().to_owned(),
        });
        let [header, claims] = [header, claims].map(|it| URL_SAFE_NO_PAD.encode(it.to_string()));
        let message = format!("{header}.{claims}");
        let signature = key.sign(message.as_bytes());
        format!("{message}.{}", URL_SAFE_NO_PAD.encode(signature.as_bytes()))
    }

    /// What the machine whose key has the principal `principal` says of
    /// itself, if that is `key` and signed this.
    ///
    /// # Errors
    ///
    /// When it did not, or the token says it in a way that is not taken.
    pub fn check_own(
        &self,
        principal: &Principal,
        key: &ResistantKey,
    ) -> Result<Vouched, Untrusted> {
        let key = key.key();
        let own = self.scheme == Scheme::Own(key.algorithm());
        if !own || !principal.is_of(key) || principal.to_string() != self.key {
            return Err(Untrusted::OtherKey);
        }
        let signature = Signature::from_parts(key.algorithm(), &self.signature);
        if !signature.is_some_and(|it| key.verify(self.signed.as_bytes(), &it)) {
            return Err(Untrusted::Forged);
        }
        self.told(&self.key, || {
            let work = OwnClaims::work(&self.claims).ok_or(Untrusted::Claims)?;
            Ok(Says::Machine(*principal, work))
        })
    }

    /// What it says, now that the key of `issuer` is known to have signed it.
    fn told(
        &self,
        issuer: &str,
        says: impl FnOnce() -> Result<Says, Untrusted>,
    ) -> Result<Vouched, Untrusted> {
        let claims: Claims = told(&self.claims).ok_or(Untrusted::Claims)?;
        if claims.iss != issuer {
            return Err(Untrusted::OtherIssuer);
        }
        if claims.jti.is_empty() || claims.jti.len() > LONGEST_ID {
            return Err(Untrusted::Claims);
        }
        Ok(Vouched {
            says: says()?,
            id: claims.jti,
            audience: claims.aud,
            issued: claims.iat,
            from: claims.nbf,
            until: claims.exp,
        })
    }
}

impl Vouched {
    /// Who says what.
    pub(crate) const fn says(&self) -> &Says {
        &self.says
    }

    /// The hash of the token's issuer and of its id, which no other token
    /// has: whoever takes a token once knows it by this.
    #[must_use]
    pub fn fingerprint(&self) -> [u8; 32] {
        // No URL of an issuer is a principal and neither has a space, so
        // nothing runs into the id.
        let issuer = match &self.says {
            Says::Job(issuer, _) => issuer.url().to_owned(),
            Says::Machine(principal, _) => principal.to_string(),
        };
        Derived::from_context(CONTEXT).hash([issuer.as_bytes(), b" ", self.id.as_bytes()])
    }

    /// The token's id, which its issuer gives to no other.
    #[must_use]
    pub fn id(&self) -> &str {
        &self.id
    }

    /// What the job chose for the token to say.
    #[must_use]
    pub fn audience(&self) -> &str {
        &self.audience
    }

    /// When it was signed, in seconds since 1970.
    #[must_use]
    pub const fn issued(&self) -> u64 {
        self.issued
    }

    /// From when it holds, in seconds since 1970.
    #[must_use]
    pub const fn from(&self) -> u64 {
        self.from
    }

    /// From when it no longer holds, in seconds since 1970.
    #[must_use]
    pub const fn until(&self) -> u64 {
        self.until
    }

    /// Whether it holds at `now`, in seconds since 1970.
    #[must_use]
    pub const fn holds_at(&self, now: u64) -> bool {
        self.from <= now && now < self.until
    }

    /// The job it is of, if a service signed it for one.
    #[must_use]
    pub const fn job(&self) -> Option<&Job> {
        match &self.says {
            Says::Job(_, job) => Some(job),
            Says::Machine(..) => None,
        }
    }
}
