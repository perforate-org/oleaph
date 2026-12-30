//! The tokens that GitHub Actions and GitLab CI sign for their jobs.
//!
//! A job can have its service sign a short-lived JSON Web Token that says
//! which repository it runs for, on what event, and one string of the job's
//! choosing, the audience. This crate reads such a token, checks it with the
//! service's public key, and says what job it is of. A [`Publisher`] says
//! which jobs may put versions of an app.
//!
//! Every member of a Byzantine fault tolerant shard checks a token for
//! itself, so what is taken and what is refused hangs on the token, the
//! issuer and the key alone: no clock is read here, nothing is fetched, and a
//! token that could be read in two ways is refused.
//!
//! - A repository is known by its number. Its name may pass to another
//!   repository, and is only there to be shown.
//! - Only RS256 with keys of 2048 to 4096 bits is taken, whatever else a
//!   token's header asks for. It is what both services sign with, and a
//!   quantum computer breaks it.
//! - Of the events that start jobs only those are known here that say whose
//!   code runs: [`Trigger`] lists them.
//!
//! A [`Machine`] with a key of its own, of a kind that no quantum computer is
//! known to break, signs such tokens itself. What one says of the code it
//! built is its own word.
//!
//! ```no_run
//! use oleaph_jobs::{Issuer, Service, ServiceKey, Token};
//!
//! # fn check(text: &str, listed: &[u8], now: u64) -> Option<String> {
//! let issuer = Issuer::new("https://gitlab.com", Service::GitLab).ok()?;
//! let keys = ServiceKey::read_list(listed).ok()?;
//! let token = Token::read(text).ok()?;
//! let key = keys.iter().find(|key| key.id() == token.key_id())?;
//! let vouched = token.check(&issuer, key).ok()?;
//! vouched.holds_at(now).then(|| vouched.audience().to_owned())
//! # }
//! ```

mod ask;
mod claims;
mod errand;
mod issuer;
mod job;
mod key;
mod origin;
mod publisher;
mod shape;
mod token;
mod word;

pub use ask::{Ask, BadPublisherId, BadRight, Contents, PublisherId, Right};
pub use errand::Errand;
pub use issuer::{InvalidConfiguration, InvalidIssuer, Issuer, Service};
pub use job::{Job, Protection, Repository, Trigger, Unnamed, Untold, Work};
pub use key::{InvalidKeys, ServiceKey};
pub use origin::{BadOrigin, Origin};
pub use publisher::{
    BadPublisher, Grant, Incomplete, Keyring, Machine, Publisher, Reach, Refused, Shown, Source,
    Unvouched,
};
pub use token::{Malformed, Token, Untrusted, Vouched};
