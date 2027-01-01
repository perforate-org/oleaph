//! Whom the apps of each space know an account's owner as.

use oleaph_procedure::{Map, Query, Update};
use serde::{Deserialize, Serialize};

use crate::account::Account;
use crate::hex::Hex;
use crate::kept::Kept;
use crate::key::digest;
use crate::refused::Refused;

/// The most numbers that an account has in one space, and the most domains at
/// which one of them is used.
const MOST: u32 = 20;
const MOST_DOMAINS: usize = 5;

/// The longest that a domain's name is, with a port.
const LONGEST_DOMAIN: usize = 253 + 6;

/// The space that somebody signs in to, by its number, and the domain at which
/// one of its apps asks them to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Place {
    space: String,
    domain: String,
}

impl Place {
    /// The space, by its number.
    pub(crate) fn space(&self) -> &str {
        &self.space
    }

    /// Whether it can be one.
    pub(crate) fn is_well_formed(&self) -> bool {
        let part = |byte: u8| byte.is_ascii_lowercase() || byte.is_ascii_digit();
        let domain = self.domain.bytes();
        is_space(&self.space)
            && (1..=LONGEST_DOMAIN).contains(&self.domain.len())
            && domain
                .into_iter()
                .all(|byte| part(byte) || b".-:".contains(&byte))
    }
}

/// Whether `text` can be the number of a space.
pub(crate) fn is_space(text: &str) -> bool {
    text.parse::<u64>()
        .is_ok_and(|number| number.to_string() == text)
}

/// Somebody, as one space knows them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Person {
    /// The domains at which they let the number be used.
    domains: Vec<String>,
    /// When it was first used, and last, in milliseconds from the Unix epoch.
    since: u64,
    used: u64,
}

/// The numbers that an account has: by the account, the space and the number.
fn persons() -> Map<(Vec<u8>, String, Vec<u8>), Kept<Person>> {
    Map::named("persons")
}

/// Which number a sign-in is for.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum As {
    /// One that the account has in the space. That its owner chose it lets it be
    /// used at the domain from now on.
    Person(Hex),
    /// A new one, made with these 32 bytes that the browser drew at random: the
    /// app's own randomness is known to who knows the request.
    New(Hex),
}

/// The numbers that `account` has in `space`.
pub(crate) fn of(
    query: Query<'_>,
    account: &Account,
    space: &str,
) -> Result<Vec<(Vec<u8>, Person)>, Refused> {
    let first = (account.bytes(), space.to_owned(), Vec::new());
    // No number is as long.
    let last = (account.bytes(), space.to_owned(), vec![u8::MAX; 33]);
    let kept = query.range(&persons(), &(first..last), MOST)?;
    Ok(kept
        .into_iter()
        .map(|((_, _, number), person)| (number, person.into_inner()))
        .collect())
}

/// The number that `account` is to have at `place`, and what is to be kept of
/// it: nothing is written yet.
pub(crate) fn chosen(
    query: Query<'_>,
    account: &Account,
    place: &Place,
    who: &As,
) -> Result<([u8; 32], Person), Refused> {
    let now = query.now();
    let has = of(query, account, &place.space)?;
    match who {
        As::Person(number) => {
            let number = number.array().ok_or(Refused::Malformed)?;
            let (_, mut person) = (has.into_iter())
                .find(|(kept, _)| kept == &number)
                .ok_or(Refused::Missing)?;
            person.used = now;
            if !person.domains.contains(&place.domain) {
                if person.domains.len() >= MOST_DOMAINS {
                    return Err(Refused::Full);
                }
                person.domains.push(place.domain.clone());
            }
            Ok((number, person))
        }
        As::New(drawn) => {
            let drawn: [u8; 32] = drawn.array().ok_or(Refused::Malformed)?;
            if has.len() >= usize::try_from(MOST).unwrap_or(usize::MAX) {
                return Err(Refused::Full);
            }
            let parts = [&account.bytes(), place.space.as_bytes(), &drawn];
            let number = digest("oleaph-id 2027-01 person", &parts);
            let person = Person {
                domains: vec![place.domain.clone()],
                since: now,
                used: now,
            };
            Ok((number, person))
        }
    }
}

/// Keeps `person`, whom `space` knows by `number`.
pub(crate) fn put(
    update: &mut Update<'_>,
    account: &Account,
    (space, number): (&str, &[u8; 32]),
    person: Person,
) -> Result<(), Refused> {
    let key = (account.bytes(), space.to_owned(), number.to_vec());
    let _before = update.put(&persons(), &key, &Kept::new(person))?;
    Ok(())
}

/// Forgets every number of `account`.
pub(crate) fn forget(update: &mut Update<'_>, account: &Account) -> Result<(), Refused> {
    let first = (account.bytes(), String::new(), Vec::new());
    let last = (account.after(), String::new(), Vec::new());
    while update.remove_range(&persons(), &(first.clone()..last.clone()), MOST)? == MOST {}
    Ok(())
}
