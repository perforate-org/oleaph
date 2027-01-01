//! The requests that the app answers, apart from how HTTP carries them.

use oleaph_procedure::{Query, Update};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::account;
use crate::hex::Hex;
use crate::invitation;
use crate::number::Account;
use crate::person::{self, Person};
use crate::refused::Refused;
use crate::signin;
use crate::way::{self, Way};

/// A request.
#[derive(Debug, Clone, Copy)]
#[expect(
    clippy::exhaustive_structs,
    reason = "a request is this, and what puts HTTP before the app makes one"
)]
pub struct Asked<'request> {
    /// Its method, such as `GET`.
    pub method: &'request str,
    /// Its path after `/api/`, without a query.
    pub path: &'request str,
    /// The principal whose key signed it, if one did.
    pub caller: Option<&'request [u8]>,
    /// Its body.
    pub body: &'request [u8],
}

/// The answer to a request: an HTTP status and, unless there is nothing to say,
/// JSON.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Answer {
    status: u16,
    body: Option<Vec<u8>>,
}

impl Answer {
    /// The HTTP status.
    #[must_use]
    pub const fn status(&self) -> u16 {
        self.status
    }

    /// The JSON, if there is any.
    #[must_use]
    pub fn body(&self) -> Option<&[u8]> {
        self.body.as_deref()
    }

    /// Says `said`.
    fn of<T: Serialize>(said: &T) -> Result<Self, Refused> {
        let body = serde_json::to_vec(said).map_err(|_| Refused::Broken)?;
        Ok(Self {
            status: 200,
            body: Some(body),
        })
    }

    /// Says that it is done.
    const fn done() -> Self {
        Self {
            status: 204,
            body: None,
        }
    }

    /// Says why it is not.
    fn refused(why: Refused) -> Self {
        let body = serde_json::json!({ "refused": why.to_string() });
        Self {
            status: why.status(),
            body: Some(body.to_string().into_bytes()),
        }
    }
}

/// The public key of a passkey.
#[derive(Debug, Serialize)]
struct Key {
    key: Hex,
}

/// Somebody, as one space knows them, and as they see it themselves.
#[derive(Debug, Serialize)]
struct Known {
    number: Hex,
    #[serde(flatten)]
    person: Person,
}

/// The ways into an account that are to stay.
#[derive(Debug, Deserialize)]
struct Keeping {
    keep: Vec<Hex>,
}

/// Answers `asked`. What it writes is to be kept unless the status is 500.
pub fn answer(update: &mut Update<'_>, asked: &Asked<'_>) -> Answer {
    answered(update, asked).unwrap_or_else(Answer::refused)
}

fn answered(update: &mut Update<'_>, asked: &Asked<'_>) -> Result<Answer, Refused> {
    let path: Vec<&str> = asked.path.split('/').collect();
    if let ("GET", ["passkeys", id]) = (asked.method, path.as_slice()) {
        let id = Hex::read(id).ok_or(Refused::Malformed)?;
        let key = way::passkey(**update, &id)?.ok_or(Refused::Missing)?;
        return Answer::of(&Key { key });
    }
    let principal = asked.caller.ok_or(Refused::Unsigned)?;
    match (asked.method, path.as_slice()) {
        ("POST", ["account"]) => {
            account::open(update, principal, read(asked)?)?;
            Ok(Answer::done())
        }
        ("POST", ["ways"]) => {
            let _account = invitation::join(update, principal, read(asked)?)?;
            Ok(Answer::done())
        }
        (method, path) => {
            let (account, way) = way::through(**update, principal)?.ok_or(Refused::Stranger)?;
            if method == "GET" {
                return seen(**update, &account, path);
            }
            let owner = Owner {
                account: &account,
                principal,
                way,
            };
            owner.does(update, asked, path)
        }
    }
}

/// What the body of `asked` says.
fn read<T: DeserializeOwned>(asked: &Asked<'_>) -> Result<T, Refused> {
    serde_json::from_slice(asked.body).map_err(|_| Refused::Malformed)
}

/// Answers a request of the owner of `account` that only reads.
fn seen(query: Query<'_>, account: &Account, path: &[&str]) -> Result<Answer, Refused> {
    match path {
        ["account"] => Answer::of(&account::show(query, account)?),
        ["spaces", space] if person::is_space(space) => {
            let known: Vec<Known> = (person::of(query, account, space)?.into_iter())
                .map(|(number, person)| Known {
                    number: Hex::from(number),
                    person,
                })
                .collect();
            Answer::of(&known)
        }
        _ => Err(Refused::Missing),
    }
}

/// The owner of an account, through one of the ways into it.
struct Owner<'asked> {
    account: &'asked Account,
    principal: &'asked [u8],
    way: Way,
}

impl Owner<'_> {
    /// Answers a request that changes something.
    fn does(
        self,
        update: &mut Update<'_>,
        asked: &Asked<'_>,
        path: &[&str],
    ) -> Result<Answer, Refused> {
        let Self {
            account,
            principal,
            way,
        } = self;
        let manages = way.kind().manages();
        match (asked.method, path) {
            ("POST", ["invitations"]) => {
                invitation::invite(update, (principal, &way), read(asked)?)?;
            }
            ("POST", ["sign-ins"]) => {
                let begun = signin::begin(update, account, (principal, way), read(asked)?)?;
                return Answer::of(&begun);
            }
            ("DELETE", ["sign-ins"]) => signin::end(update, account, |_| true)?,
            ("DELETE", ["sign-ins", id]) => {
                let id = Hex::read(id).ok_or(Refused::Missing)?;
                signin::end_one(update, account, &id)?;
            }
            ("DELETE", ["ways", gone]) => {
                let gone = Hex::read(gone).ok_or(Refused::Missing)?;
                // A browser may have itself forgotten.
                if !manages && gone.as_bytes() != principal {
                    return Err(Refused::Weak);
                }
                account::remove_way(update, account, gone.as_bytes())?;
            }
            ("POST", ["recovery"]) if manages => {
                let Keeping { keep } = read(asked)?;
                account::recover(update, account, &keep)?;
            }
            ("DELETE", ["account"]) if manages => account::close(update, account)?,
            ("POST", ["recovery"]) | ("DELETE", ["account"]) => return Err(Refused::Weak),
            _ => return Err(Refused::Missing),
        }
        Ok(Answer::done())
    }
}
