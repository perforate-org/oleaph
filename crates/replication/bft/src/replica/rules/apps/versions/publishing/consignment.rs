//! What whoever has a job's token brings a shard for an app of one of the
//! spaces that share it.
//!
//! The shard keeps nothing for a token there: no pass, nor that it was
//! brought. What it kept would be one space's and take room from all, and stay
//! behind when the space moves. Each step brings the token again, and all that
//! is asked by it, and the members check it anew. Bringing a step twice gains
//! nothing: of one that the shard took there is nothing left to do, which
//! counts for nothing, and a version that is to go live is for so many changes
//! of the live version and no more.
//!
//! A step counts for the space as if one who writes to it had asked for it.

use std::io;

use oleaph_changes::Author;
use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_jobs::{Origin, Right};
use oleaph_storage::{Debut, Digest, Editions, Install, Installed, Manifest, Packed};

use super::delivery::{Commission, Delivery};
use super::{Publishing, another};
use crate::committee::Committee;
use crate::replica::rules::Disallowed;
use crate::replica::rules::roster::Roster;
use crate::replica::rules::shared::Tenant;
use crate::view::Time;

/// A step in putting a version of an app of a space that shares its shard,
/// with the token that lets whoever has it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Consignment {
    commission: Commission,
    step: Step,
}

/// What of the version one brings, or has the shard do.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Step {
    /// This part of it. The last that the shard lacked has it make the version
    /// ready to run.
    Part(Packed),
    /// To make the version ready to run, all of whose parts it has.
    Ready,
    /// To put the version in place.
    Version,
    /// To have the app, which runs the version, write its data from then on in
    /// the newest format that the version knows.
    Format,
}

const PART: u8 = 1;
const READY: u8 = 2;
const VERSION: u8 = 3;
const FORMAT: u8 = 4;

/// What a [`Consignment`] starts with in an order, where a [`Delivery`] starts
/// with another.
const CONSIGNED: u8 = 0;

impl Consignment {
    /// `step` of what `commission` lets.
    #[must_use]
    pub const fn new(commission: Commission, step: Step) -> Self {
        Self { commission, step }
    }

    /// The parts of the version, if it is of one.
    pub(in crate::replica::rules::apps) const fn manifest(&self) -> Option<&Manifest> {
        self.commission.manifest()
    }

    /// Its bytes, for the space that it is known to be for.
    ///
    /// # Errors
    ///
    /// When something is too long for its prefix.
    pub fn encode(&self) -> io::Result<Vec<u8>> {
        let mut out = Vec::new();
        self.commission.encode(&mut out)?;
        match &self.step {
            Step::Part(packed) => {
                out.push(PART);
                put_bytes(&mut out, packed.bytes())?;
            }
            Step::Ready => out.push(READY),
            Step::Version => out.push(VERSION),
            Step::Format => out.push(FORMAT),
        }
        Ok(out)
    }

    /// Reads what [`Consignment::encode`] wrote.
    ///
    /// # Errors
    ///
    /// When it is something else.
    pub fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        let mut reader = Reader::new(bytes);
        let commission = Commission::decode(&mut reader)?;
        let step = match reader.read::<u8>()? {
            PART => Step::Part(Packed::kept(reader.bytes()?)),
            READY => Step::Ready,
            VERSION => Step::Version,
            FORMAT => Step::Format,
            other => return Err(DecodeError::Tag(other)),
        };
        reader.finish()?;
        Ok(Self { commission, step })
    }

    /// What a space that shares the shard of `publishing` has it install by this,
    /// if its roster is `roster` and its apps are `installed`, and by whom:
    /// `None` when it has the version as is asked.
    ///
    /// # Errors
    ///
    /// Why nothing comes of it.
    pub(in crate::replica::rules::apps) fn installs(
        &self,
        publishing: &Publishing,
        (roster, installed): (&Roster, &Installed),
        (committee, now): (&Committee, Time),
    ) -> Result<Option<(Install, Author)>, Disallowed> {
        let Self { commission, step } = self;
        let ask = commission.ask();
        let enrolled = roster.publishers().called(ask.publisher())?;
        let app = enrolled.app();
        let debut = match ask.right() {
            Right::Live => Debut::Live,
            Right::Candidate => Debut::Trial,
            Right::PullRequest(_) | Right::Closing(_) | _ => {
                return Err(Disallowed::new(
                    "on a shard that spaces share, no app runs for a pull request",
                ));
            }
        };
        let manifest = commission.manifest().ok_or_else(another)?;
        let version = manifest.body();
        if version.bytes() != ask.contents().body() {
            return Err(another());
        }
        let kept = installed
            .apps()
            .find_map(|(name, kept)| (name == app).then_some(kept));
        let is_live = kept.is_some_and(|kept| kept.live() == version);
        if matches!(step, Step::Format) {
            if debut == Debut::Trial || !is_live {
                return Err(Disallowed::new(format_args!(
                    "{app} does not run the version"
                )));
            }
        } else if is_live || is_tried(debut, kept, version) {
            return Ok(None);
        } else if debut == Debut::Live {
            roster.is_turn(app, ask.turn())?;
        } else if kept.is_none() {
            return Err(Disallowed::new(
                "a candidate is of an app that has a live version",
            ));
        }
        // The last, as it takes the longest.
        let vouched = publishing.vouched(enrolled.publisher(), commission, committee, now)?;
        let by = Author::Publisher(ask.publisher(), Origin::of(&vouched));
        let install = match step {
            Step::Part(packed) => Install::Part(packed.clone()),
            Step::Ready => Install::Preparation(manifest.clone()),
            Step::Version => Install::Assembly {
                app: app.clone(),
                debut,
                manifest: manifest.clone(),
            },
            Step::Format => Install::Format {
                app: app.clone(),
                with: version,
            },
        };
        Ok(Some((install, by)))
    }
}

/// What an [`Order::Deliver`](crate::Order::Deliver) holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Arrival {
    /// This, for an app of the shard's own.
    Own(Delivery),
    /// This, for an app of a space that shares the shard.
    Of(Tenant, Box<Consignment>),
}

impl Arrival {
    /// Its bytes.
    pub(crate) fn encode(&self) -> io::Result<Vec<u8>> {
        match self {
            Self::Own(delivery) => delivery.encode(),
            Self::Of(tenant, consignment) => {
                let head = [&[CONSIGNED], tenant.get().to_le_bytes().as_slice()].concat();
                Ok([head, consignment.encode()?].concat())
            }
        }
    }

    /// Reads what [`Arrival::encode`] wrote.
    pub(crate) fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        let Some(rest) = bytes.strip_prefix(&[CONSIGNED]) else {
            return Delivery::decode(bytes).map(Self::Own);
        };
        let (number, rest) = rest.split_first_chunk().ok_or(DecodeError::Truncated)?;
        let tenant = Tenant::new(u64::from_le_bytes(*number));
        let consignment = Consignment::decode(rest)?;
        Ok(Self::Of(tenant, Box::new(consignment)))
    }
}

/// Whether an app of which these are `kept` has `version` to be tried, where
/// that is what is asked.
fn is_tried(debut: Debut, kept: Option<&Editions>, version: Digest) -> bool {
    debut == Debut::Trial && kept.is_some_and(|kept| kept.tried().contains(&version))
}
