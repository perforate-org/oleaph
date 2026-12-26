//! Vouchers: what lets someone outside the namespace reach objects of an
//! app's bucket, which is closed to everyone but the app.
//!
//! Whoever is to hold a voucher makes its secret ([`Secret`]) and hands
//! the app only its hash ([`VoucherId`]), which the app records in its
//! bucket with what the voucher lets ([`Voucher`]): the keys it reaches,
//! by a prefix, to read or to write, until when, and for whom. The secret
//! never passes through the namespace's history, so no replica, and no one
//! who reads the history, can redeem it.
//!
//! A voucher issued to a principal ([`Holder::Principal`]) is redeemed
//! only with a request that principal signs, so a secret that leaks
//! (from a cookie, a log or a cache) is worth nothing alone. A voucher
//! issued to the bearer is one that a link shares.
//!
//! # How a page uses one
//!
//! A node's HTTP entry (`oleaph-http`) answers
//! `/<namespace>/_objects/<bucket>/<key>` by a voucher, at the origin of
//! the apps' pages. A page that shows an app's attachments:
//!
//! 1. makes a secret, `crypto.getRandomValues(new Uint8Array(32))`, and
//!    its id, the SHA-256 of `oleaph 2026-12 objects voucher`, a zero
//!    byte, and the secret (`crypto.subtle.digest`);
//! 2. calls a procedure of the app, signed as its user, with the id; the
//!    procedure checks what the caller may see and vouches by the id for
//!    the caller, `Voucher::reading(prefix, now + hour).held_by(&caller)`,
//!    for an hour, say, made again when the page opens;
//! 3. keeps the secret in its service worker, which adds it as the query's
//!    `voucher` field to each fetch under `_objects`, and signs the request
//!    with the user's session key, as for any signed request: the
//!    signature covers the query too, and so the voucher's secret.
//!
//! ```js
//! // sw.js
//! self.addEventListener("fetch", (event) => {
//!   const url = new URL(event.request.url);
//!   if (url.origin === location.origin && url.pathname.startsWith("/notes/_objects/")) {
//!     event.respondWith(vouched(event.request, url));
//!   }
//! });
//!
//! async function vouched(request, url) {
//!   url.searchParams.set("voucher", await secret()); // unpadded base64url
//!   const body = new Uint8Array(await request.arrayBuffer());
//!   const expiry = Date.now() + 60_000;
//!   // oleaph-chain, oleaph-signature and oleaph-expiry, as the app's
//!   // signing library makes them for any request.
//!   const signed = await sign(request.method, url.pathname + url.search, body, expiry);
//!   const headers = new Headers(request.headers);
//!   for (const [name, value] of Object.entries(signed)) headers.set(name, value);
//!   const bodied = request.method === "PUT" ? body : undefined;
//!   return fetch(url, { method: request.method, headers, body: bodied });
//! }
//! ```
//!
//! An `<img>` or a download link then names the object by its path
//! alone, and no one but the signed-in user redeems what the page holds.
//! A page with no service worker may carry the secret in an
//! `oleaph-voucher` cookie instead, scoped to the bucket's path
//! (`Path=/notes/_objects/attachments/; Secure; SameSite=Strict`); such a
//! request is signed by no one, so its voucher is the bearer's. A link to
//! share is a bearer voucher with a short lifetime, its secret in the
//! link's query.
//!
//! An object for anyone to read, as a public page shows an image, is one
//! the app opens ([`Vouchers::open`](crate::Vouchers::open)): a request
//! that names no voucher reads it, and only it, until the app closes it.

use std::fmt;
use std::str::FromStr;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_crypto::Principal;
use oleaph_storage::AppName;
use sha2::{Digest as _, Sha256};

use crate::entry::Moment;
use crate::name::{MOST_KEY, ObjectKey};

/// The fewest bytes a secret holds.
pub const LEAST_SECRET: usize = 16;

/// The most bytes a secret holds.
const MOST_SECRET: usize = 64;

/// What a secret's hash is taken after, so that it names nothing else:
/// a browser takes it with Web Crypto's SHA-256 as the node does.
const CONTEXT: &[u8] = b"oleaph 2026-12 objects voucher\0";

/// What the id of an object opened to anyone hashes before its key.
const OPENED: &[u8] = b"oleaph 2026-12 objects opened\0";

/// The byte a voucher's encoding starts with: the version of its format.
const FORMAT: u8 = 1;

/// The tag of [`Access::Read`].
const READ: u8 = 0;
/// The tag of [`Access::Write`].
const WRITE: u8 = 1;

/// The tag of [`Holder::Bearer`].
const BEARER: u8 = 0;
/// The tag of [`Holder::Principal`], its bytes after it.
const PRINCIPAL: u8 = 1;

/// The secret of a voucher, which only its holder knows: 16 to 64 bytes,
/// in text as unpadded URL-safe base64.
#[derive(Clone, PartialEq, Eq)]
pub struct Secret(Vec<u8>);

impl Secret {
    /// The secret of `bytes`, if they are 16 to 64.
    #[must_use]
    pub fn from_bytes(bytes: &[u8]) -> Option<Self> {
        (LEAST_SECRET..=MOST_SECRET)
            .contains(&bytes.len())
            .then(|| Self(bytes.to_vec()))
    }

    /// The id it is recorded by: the SHA-256 of
    /// `oleaph 2026-12 objects voucher`, a zero byte, and the secret.
    #[must_use]
    pub fn id(&self) -> VoucherId {
        VoucherId(
            Sha256::new()
                .chain_update(CONTEXT)
                .chain_update(&self.0)
                .finalize()
                .into(),
        )
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(..)")
    }
}

/// Why text is not a [`Secret`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
#[error("a voucher's secret is 16 to 64 bytes in unpadded URL-safe base64")]
pub struct NotASecret;

impl FromStr for Secret {
    type Err = NotASecret;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let bytes = URL_SAFE_NO_PAD.decode(text).map_err(|_| NotASecret)?;
        Self::from_bytes(&bytes).ok_or(NotASecret)
    }
}

/// What a voucher is recorded by: the hash of its secret, 32 bytes, in
/// text as 64 lowercase hex digits.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct VoucherId([u8; 32]);

impl VoucherId {
    /// The id of the voucher that opens the object at `key` to anyone, as
    /// a public bucket does: the SHA-256 of `oleaph 2026-12 objects
    /// opened`, a zero byte, and the key. No secret's id is one, as those
    /// hash another context first, so no one holds its secret: it is
    /// redeemed by a request that names no voucher.
    #[must_use]
    pub fn opening(key: &ObjectKey) -> Self {
        Self(
            Sha256::new()
                .chain_update(OPENED)
                .chain_update(key.as_str())
                .finalize()
                .into(),
        )
    }

    /// The id of `bytes`, if they are 32.
    #[must_use]
    pub fn from_bytes(bytes: &[u8]) -> Option<Self> {
        bytes.try_into().ok().map(Self)
    }

    /// Its bytes.
    #[must_use]
    pub const fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }
}

impl fmt::Display for VoucherId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.iter().try_for_each(|byte| write!(f, "{byte:02x}"))
    }
}

impl fmt::Debug for VoucherId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "VoucherId({self})")
    }
}

/// What a voucher lets its holder do with the objects it reaches.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Access {
    /// Read them.
    Read,
    /// Put them, and read them.
    Write,
}

impl Access {
    /// Whether a voucher that lets this lets `asked` too.
    const fn lets(self, asked: Self) -> bool {
        matches!((self, asked), (Self::Write, _) | (Self::Read, Self::Read))
    }
}

/// Whom an object is asked for as.
#[derive(Debug, Clone, Copy)]
#[non_exhaustive]
pub enum Claimant<'a> {
    /// Whoever holds this secret, and the principal who signed the request,
    /// if one did.
    Holder(&'a Secret, Option<&'a Principal>),
    /// Anyone, with no voucher of their own: one reaches an object opened
    /// to all.
    Anyone,
    /// This app, through a server that answers for it: it needs no voucher
    /// in a bucket of its own, or in one no app made.
    App(&'a AppName),
}

/// Who may redeem a voucher.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Holder {
    /// Whoever knows its secret, as a link shares it.
    Bearer,
    /// Only the principal who signs the request that redeems it, and
    /// knows its secret.
    Principal(Principal),
}

/// What a voucher lets, in a bucket: the objects whose keys start with a
/// prefix, to read or to write, until a moment, for a holder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Voucher {
    prefix: String,
    access: Access,
    until: Moment,
    holder: Holder,
}

/// Why a [`Voucher`] cannot be made.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
#[error("a voucher's prefix is at most as long as a key")]
pub struct PrefixTooLong;

impl Voucher {
    /// A voucher that lets `holder` reach, as `access` says, the objects
    /// whose keys start with `prefix`, every one for an empty prefix,
    /// before `until`.
    ///
    /// # Errors
    ///
    /// [`PrefixTooLong`] for a prefix longer than [`MOST_KEY`].
    pub fn new(
        prefix: impl Into<String>,
        access: Access,
        until: Moment,
        holder: Holder,
    ) -> Result<Self, PrefixTooLong> {
        let prefix = prefix.into();
        if prefix.len() > MOST_KEY {
            return Err(PrefixTooLong);
        }
        Ok(Self {
            prefix,
            access,
            until,
            holder,
        })
    }

    /// The voucher that opens the object at `key` to anyone, to read,
    /// before `until`: it is recorded by [`VoucherId::opening`].
    pub(crate) fn opening(key: &ObjectKey, until: Moment) -> Self {
        Self {
            prefix: key.as_str().to_owned(),
            access: Access::Read,
            until,
            holder: Holder::Bearer,
        }
    }

    /// The prefix of the keys it reaches.
    #[must_use]
    pub fn prefix(&self) -> &str {
        &self.prefix
    }

    /// What it lets.
    #[must_use]
    pub const fn access(&self) -> Access {
        self.access
    }

    /// The moment it no longer lets anything.
    #[must_use]
    pub const fn until(&self) -> Moment {
        self.until
    }

    /// Who may redeem it.
    #[must_use]
    pub const fn holder(&self) -> Holder {
        self.holder
    }

    /// Whether it lets `signer` (whoever signed the request, if anyone
    /// did) do `asked` with `key` at `now`.
    pub(crate) fn lets(
        &self,
        key: &ObjectKey,
        asked: Access,
        signer: Option<&Principal>,
        now: Moment,
    ) -> bool {
        let held = match &self.holder {
            Holder::Bearer => true,
            Holder::Principal(principal) => signer == Some(principal),
        };
        held && now < self.until
            && self.access.lets(asked)
            && key.as_str().starts_with(self.prefix.as_str())
    }

    /// Its bytes in the catalog, after the moment `made` the bucket was
    /// made, so that it lets nothing in a bucket made again by the name.
    pub(crate) fn encode(&self, made: Moment) -> Vec<u8> {
        let mut out = vec![FORMAT];
        out.extend_from_slice(&made.millis().to_le_bytes());
        out.extend_from_slice(&self.until.millis().to_le_bytes());
        out.push(match self.access {
            Access::Read => READ,
            Access::Write => WRITE,
        });
        match &self.holder {
            Holder::Bearer => out.push(BEARER),
            Holder::Principal(principal) => {
                out.push(PRINCIPAL);
                // A principal is at most 29 bytes, so it always fits.
                let _fits = put_bytes(&mut out, principal.as_bytes());
            }
        }
        // A prefix is at most a key long, so it always fits.
        let _fits = put_bytes(&mut out, self.prefix.as_bytes());
        out
    }

    /// The voucher [`Voucher::encode`] wrote as `bytes`, and the moment
    /// its bucket was made.
    pub(crate) fn decode(bytes: &[u8]) -> Result<(Moment, Self), DecodeError> {
        let mut reader = Reader::new(bytes);
        let format = reader.read::<u8>()?;
        if format != FORMAT {
            return Err(DecodeError::Version(format));
        }
        let made = Moment::from_millis(reader.read::<u64>()?);
        let until = Moment::from_millis(reader.read::<u64>()?);
        let access = match reader.read::<u8>()? {
            READ => Access::Read,
            WRITE => Access::Write,
            other => return Err(DecodeError::Tag(other)),
        };
        let holder = match reader.read::<u8>()? {
            BEARER => Holder::Bearer,
            PRINCIPAL => Holder::Principal(
                Principal::from_bytes(reader.bytes()?).ok_or(DecodeError::Invalid)?,
            ),
            other => return Err(DecodeError::Tag(other)),
        };
        let prefix =
            String::from_utf8(reader.bytes()?.to_vec()).map_err(|_| DecodeError::Invalid)?;
        reader.finish()?;
        let voucher = Self::new(prefix, access, until, holder).map_err(|_| DecodeError::Invalid)?;
        Ok((made, voucher))
    }
}
