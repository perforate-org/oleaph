//! A token: read, then checked.

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use oleaph_crypto::Derived;
use serde::Deserialize;

use crate::claims::told;
use crate::{Issuer, Job, ServiceKey, Untold, job};

/// How long a token may be.
const LONGEST: usize = 16 * 1024;
/// How long the id a service gives a token may be.
const LONGEST_ID: usize = 128;

/// What the hash of a token's name is keyed by.
const CONTEXT: &str = "oleaph 2026-12 a job's token";

/// A token as it came. Nothing it says is known to be so: [`Token::check`]
/// tells.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Token {
    /// What is signed: the header and the claims, as they came.
    signed: String,
    /// The name of the key.
    key: String,
    claims: Vec<u8>,
    signature: Vec<u8>,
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
    /// Its header does not name a key for RS256, or wants something heeded
    /// that is not known here.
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

/// What a service says of a job, by a token its key signed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Vouched {
    issuer: Issuer,
    id: String,
    audience: String,
    issued: u64,
    from: u64,
    until: u64,
    job: Job,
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
    /// When it is none, or not one signed with RS256.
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
        if header.alg != "RS256" || header.crit.is_some() {
            return Err(Malformed::Scheme);
        }
        Ok(Self {
            signed: signed.to_owned(),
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
        if key.id() != self.key {
            return Err(Untrusted::OtherKey);
        }
        if !key.signed(self.signed.as_bytes(), &self.signature) {
            return Err(Untrusted::Forged);
        }
        let claims: Claims = told(&self.claims).ok_or(Untrusted::Claims)?;
        if claims.iss != issuer.url() {
            return Err(Untrusted::OtherIssuer);
        }
        if claims.jti.is_empty() || claims.jti.len() > LONGEST_ID {
            return Err(Untrusted::Claims);
        }
        Ok(Vouched {
            issuer: issuer.clone(),
            id: claims.jti,
            audience: claims.aud,
            issued: claims.iat,
            from: claims.nbf,
            until: claims.exp,
            job: job::told(issuer, &self.claims)?,
        })
    }
}

impl Vouched {
    /// The service that says so.
    #[must_use]
    pub const fn issuer(&self) -> &Issuer {
        &self.issuer
    }

    /// The hash of the token's issuer and of its id, which no other token
    /// has: whoever takes a token once knows it by this.
    #[must_use]
    pub fn fingerprint(&self) -> [u8; 32] {
        // No URL of an issuer has a space, so neither runs into the other.
        let parts = [self.issuer.url().as_bytes(), b" ", self.id.as_bytes()];
        Derived::from_context(CONTEXT).hash(parts)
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

    /// The job it is of.
    #[must_use]
    pub const fn job(&self) -> &Job {
        &self.job
    }
}
