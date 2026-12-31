//! What the members of a committee saw on the lists of keys that CI services
//! serve.
//!
//! No member may be trusted to say alone which key signs a service's tokens.
//! Each looks at the list itself and says in the ledger, by its signature,
//! which keys it saw there and when. A key counts while a quorum saw it within
//! [`FRESH`]: a key that the service took off its list stops counting by
//! itself. One more than the faults would not do. An honest member may be
//! shown a false list, by whoever stands between it and the service, and a
//! quorum holds up to that many of those beside the faulty.

use std::collections::BTreeMap;
use std::io;
use std::time::Duration;

use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_consensus::NodeId;
use oleaph_jobs::{Issuer, Service, ServiceKey};

use super::super::super::super::Disallowed;
use crate::committee::{Committee, Domain};
use crate::replica::DRIFT;
use crate::view::Time;
use crate::wire::{put_count, put_node, read_node};

/// What a member's signature on a sighting is over, after the domain.
const SIGHTING: &[u8] = b"oleaph-bft service key";

/// How long what a member saw counts.
pub(super) const FRESH: Duration = Duration::from_secs(86_400);

/// How many keys a member may say it saw lately: the services of a shard's
/// apps list a few each, and a faulty member must not fill the state.
pub(super) const MOST: usize = 64;

/// A key that a member saw on the list of the service that signs with it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sighting {
    issuer: Issuer,
    key: ServiceKey,
    at: Time,
}

impl Sighting {
    /// `key`, seen at `at` on the list of `issuer`.
    #[must_use]
    pub const fn new(issuer: Issuer, key: ServiceKey, at: Time) -> Self {
        Self { issuer, key, at }
    }

    /// What a member signs in `domain` to say that it saw what `sighting`
    /// encodes.
    pub(crate) fn statement(sighting: &[u8], domain: Domain) -> Vec<u8> {
        [domain.as_bytes().as_slice(), SIGHTING, sighting].concat()
    }

    /// Its bytes: `service u8 | url | id | modulus | at u64`, those between
    /// length prefixed.
    pub(crate) fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        // Writing to a vector does not fail, and each is short.
        let _name = Name::of(&self.issuer, self.key.id()).encode(&mut out);
        let _modulus = put_bytes(&mut out, self.key.modulus());
        out.extend_from_slice(&self.at.get().to_le_bytes());
        out
    }

    /// Reads what [`Sighting::encode`] wrote.
    pub(super) fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        let mut reader = Reader::new(bytes);
        let Name { service, url, id } = Name::decode(&mut reader)?;
        let service = service_of(service)?;
        let issuer = Issuer::new(&url, service).map_err(|_| DecodeError::Invalid)?;
        let key = ServiceKey::new(id, reader.bytes()?.to_vec()).ok_or(DecodeError::Invalid)?;
        let at = Time::new(reader.read()?);
        reader.finish()?;
        Ok(Self { issuer, key, at })
    }

    /// The service that lists it.
    pub(super) const fn issuer(&self) -> &Issuer {
        &self.issuer
    }
}

const GITHUB: u8 = 1;
const GITLAB: u8 = 2;

/// The service of the tag `tag`.
const fn service_of(tag: u8) -> Result<Service, DecodeError> {
    match tag {
        GITHUB => Ok(Service::GitHub),
        GITLAB => Ok(Service::GitLab),
        other => Err(DecodeError::Tag(other)),
    }
}

/// What a key goes by: its service's kind and URL, and what that calls it.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Name {
    service: u8,
    url: String,
    id: String,
}

impl Name {
    fn of(issuer: &Issuer, id: &str) -> Self {
        let service = match issuer.service() {
            Service::GitHub => GITHUB,
            Service::GitLab => GITLAB,
            // No publisher of another kind is registered.
            _ => 0,
        };
        Self {
            service,
            url: issuer.url().to_owned(),
            id: id.to_owned(),
        }
    }

    fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        out.push(self.service);
        put_bytes(out, self.url.as_bytes())?;
        put_bytes(out, self.id.as_bytes())
    }

    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            service: reader.read()?,
            url: text(reader)?,
            id: text(reader)?,
        })
    }
}

/// Reads a length-prefixed text off the front of `reader`.
fn text(reader: &mut Reader<'_>) -> Result<String, DecodeError> {
    let bytes = reader.bytes()?.to_vec();
    String::from_utf8(bytes).map_err(|_| DecodeError::Invalid)
}

/// A key as one member saw it last.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Seen {
    modulus: Vec<u8>,
    at: Time,
}

/// What each member saw lately.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Sightings(BTreeMap<NodeId, BTreeMap<Name, Seen>>);

impl Sightings {
    /// None.
    pub(super) const fn new() -> Self {
        Self(BTreeMap::new())
    }

    /// Forgets what was seen too long ago at `now`, and what `is_wanted` says
    /// no publisher has a use for.
    pub(super) fn keep_while(&mut self, now: Time, is_wanted: impl Fn(&str) -> bool) {
        for seen in self.0.values_mut() {
            seen.retain(|name, seen| counts(seen.at, now) && is_wanted(&name.url));
        }
        self.0.retain(|_, seen| !seen.is_empty());
    }

    /// Takes in what `member` saw, by its word at `now`.
    ///
    /// # Errors
    ///
    /// When it is of another time, says nothing new, or is one too many.
    pub(super) fn take(
        &mut self,
        member: NodeId,
        sighting: Sighting,
        now: Time,
    ) -> Result<(), Disallowed> {
        let Sighting { issuer, key, at } = sighting;
        // Its word may be brought again by anyone, so its own time counts,
        // which may be a little ahead of the committee's.
        if at > now.after(DRIFT) || !counts(at, now) {
            return Err(Disallowed::new("a key seen at another time"));
        }
        let at = at.min(now);
        let name = Name::of(&issuer, key.id());
        let known = self.0.get(&member);
        let last = known.and_then(|seen| seen.get(&name));
        if last.is_some_and(|last| last.at >= at) {
            return Err(Disallowed::new("the member said so already"));
        }
        if last.is_none() && known.is_some_and(|seen| seen.len() >= MOST) {
            return Err(Disallowed::new(format_args!(
                "a member may have seen {MOST} keys lately at most"
            )));
        }
        let modulus = key.modulus().to_vec();
        let seen = Seen { modulus, at };
        let _last = self.0.entry(member).or_default().insert(name, seen);
        Ok(())
    }

    /// The key that `issuer` calls `id`, if a quorum of `committee` saw the
    /// same lately enough at `now`.
    pub(super) fn key(
        &self,
        (issuer, id): (&Issuer, &str),
        committee: &Committee,
        now: Time,
    ) -> Option<ServiceKey> {
        let name = Name::of(issuer, id);
        let mut alike: BTreeMap<&[u8], usize> = BTreeMap::new();
        for member in committee.members() {
            let seen = self.0.get(&member).and_then(|seen| seen.get(&name));
            if let Some(seen) = seen.filter(|seen| counts(seen.at, now)) {
                let count = alike.entry(&seen.modulus).or_default();
                *count = count.saturating_add(1);
            }
        }
        let quorum = committee.quorum();
        let (modulus, _) = alike.into_iter().find(|(_, count)| *count >= quorum)?;
        ServiceKey::new(id.to_owned(), modulus.to_vec())
    }

    /// When `member` last saw the key that `issuer` calls as `key` is called,
    /// if it was this one.
    pub(super) fn last(&self, member: NodeId, issuer: &Issuer, key: &ServiceKey) -> Option<Time> {
        let seen = self.0.get(&member)?.get(&Name::of(issuer, key.id()))?;
        (seen.modulus == key.modulus()).then_some(seen.at)
    }

    /// Writes `count u32 | (member u64 | count u32 | (name | modulus |
    /// at u64)*)*`.
    pub(super) fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        put_count(out, self.0.len())?;
        for (member, seen) in &self.0 {
            put_node(out, *member)?;
            put_count(out, seen.len())?;
            for (name, last) in seen {
                name.encode(out)?;
                put_bytes(out, &last.modulus)?;
                out.extend_from_slice(&last.at.get().to_le_bytes());
            }
        }
        Ok(())
    }

    /// Reads what [`Sightings::encode`] wrote off the front of `reader`.
    pub(super) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        super::read_ordered(reader, |reader| {
            let member = read_node(reader)?;
            let seen = super::read_ordered(reader, |reader| {
                let name = Name::decode(reader)?;
                let modulus = reader.bytes()?.to_vec();
                let at = Time::new(reader.read()?);
                Ok((name, Seen { modulus, at }))
            })?;
            Ok((member, seen))
        })
        .map(Self)
    }
}

/// Whether what was seen at `at` counts at `now`.
fn counts(at: Time, now: Time) -> bool {
    now < at.after(FRESH)
}
