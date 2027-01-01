//! What a space sets on each of its shards besides its apps.

use oleaph_codec::{DecodeError, Reader};

use super::{Daemons, Destinations, Install, SignIns, Writers};
use crate::error::Result;

mod allowance;
mod bodies;
mod recording;
mod searchable;

pub use allowance::{Allowance, BadHeap, Heap};
pub use bodies::{BadBodies, Bodies};
pub use recording::{BadRecording, Recording};
pub use searchable::{BadSearchable, Searchable};

/// Who may write a shard's keys, what a call may use, where its apps
/// may call out to, which daemons may call them, whose sign-ins they take, whether
/// its replicas index its values and whether they keep what changed: each the last [`Install`] that
/// set it says, or its default.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Settings {
    writers: Writers,
    allowance: Allowance,
    destinations: Destinations,
    daemons: Daemons,
    sign_ins: SignIns,
    searchable: Searchable,
    recording: Recording,
}

impl Settings {
    /// Who may write the shard's keys.
    pub(crate) const fn writers(&self) -> Writers {
        self.writers
    }

    /// What a call may use.
    pub(crate) const fn allowance(&self) -> Allowance {
        self.allowance
    }

    /// Where the shard's apps may call out to.
    pub(crate) const fn destinations(&self) -> &Destinations {
        &self.destinations
    }

    /// The daemons of other spaces that may call the shard's apps.
    pub(crate) const fn daemons(&self) -> &Daemons {
        &self.daemons
    }

    /// The apps whose sign-ins the shard's apps take.
    pub(crate) const fn sign_ins(&self) -> &SignIns {
        &self.sign_ins
    }

    /// Whether the shard's replicas index its values for search.
    pub(crate) const fn searchable(&self) -> Searchable {
        self.searchable
    }

    /// Whether the shard's replicas keep what each write changed.
    pub(crate) const fn recording(&self) -> Recording {
        self.recording
    }

    /// Takes the setting `install` makes; one that installs or removes
    /// an app sets nothing here.
    pub(crate) fn set(&mut self, install: Install) {
        match install {
            Install::Writers(writers) => self.writers = writers,
            Install::Fuel(fuel) => self.allowance = self.allowance.burning(fuel),
            Install::ReadFuel(fuel) => self.allowance = self.allowance.reading(fuel),
            Install::Heap(heap) => self.allowance = self.allowance.holding(heap),
            Install::Bodies(bodies) => self.allowance = self.allowance.exchanging(bodies),
            Install::Destinations(destinations) => self.destinations = destinations,
            Install::Daemons(daemons) => self.daemons = daemons,
            Install::SignIns(apps) => self.sign_ins = apps,
            Install::Searchable(searchable) => self.searchable = searchable,
            Install::Recording(recording) => self.recording = recording,
            Install::App { .. }
            | Install::Removal(_)
            | Install::Erasure(_)
            | Install::Grants { .. }
            | Install::Config { .. }
            | Install::Curb { .. }
            | Install::Limits { .. }
            | Install::Pause { .. }
            | Install::Reads { .. }
            | Install::Sizes(_)
            | Install::Part(_)
            | Install::Assembly { .. }
            | Install::Preparation(_)
            | Install::Versions(_)
            | Install::Setup { .. }
            | Install::Enrolment { .. }
            | Install::Dismissal(_)
            | Install::Approval { .. }
            | Install::Trial { .. }
            | Install::Leaving { .. }
            | Install::Switch { .. }
            | Install::Rewriting(_)
            | Install::Format { .. }
            | Install::Steer { .. }
            | Install::Within { .. } => {}
        }
    }

    /// Appends each, in the order the fields are declared.
    ///
    /// # Errors
    ///
    /// When the destinations, the daemons or the sign-ins are too many to count.
    pub(crate) fn encode(&self, out: &mut Vec<u8>) -> Result<()> {
        self.writers.encode(out);
        self.allowance.encode(out);
        self.destinations.encode(out)?;
        self.daemons.encode(out)?;
        self.sign_ins.encode(out)?;
        self.searchable.encode(out);
        self.recording.encode(out);
        Ok(())
    }

    /// Reads what [`Settings::encode`] wrote off the front of `reader`.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            writers: Writers::decode(reader)?,
            allowance: Allowance::decode(reader)?,
            destinations: Destinations::decode(reader)?,
            daemons: Daemons::decode(reader)?,
            sign_ins: SignIns::decode(reader)?,
            searchable: Searchable::decode(reader)?,
            recording: Recording::decode(reader)?,
        })
    }
}
