//! What a namespace sets on each of its shards besides its apps.

use oleaph_codec::{DecodeError, Reader};

use super::{Destinations, Fuel, Install, Searchable, Writers};
use crate::error::Result;

/// Who may write a shard's keys, how far a call may run, where its apps
/// may call out to and whether its replicas index its values: each the
/// last [`Install`] that set it says, or its default.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Settings {
    writers: Writers,
    fuel: Fuel,
    destinations: Destinations,
    searchable: Searchable,
}

impl Settings {
    /// Anyone writes, calls run within the default fuel, apps call out
    /// nowhere and nothing is indexed.
    pub(crate) const DEFAULT: Self = Self {
        writers: Writers::Anyone,
        fuel: Fuel::DEFAULT,
        destinations: Destinations::NONE,
        searchable: Searchable::Not,
    };

    /// Who may write the shard's keys.
    pub(crate) const fn writers(&self) -> Writers {
        self.writers
    }

    /// How many instructions a call may run.
    pub(crate) const fn fuel(&self) -> Fuel {
        self.fuel
    }

    /// Where the shard's apps may call out to.
    pub(crate) const fn destinations(&self) -> &Destinations {
        &self.destinations
    }

    /// Whether the shard's replicas index its values for search.
    pub(crate) const fn searchable(&self) -> Searchable {
        self.searchable
    }

    /// Takes the setting `install` makes; one that installs or removes
    /// an app sets nothing here.
    pub(crate) fn set(&mut self, install: Install) {
        match install {
            Install::Writers(writers) => self.writers = writers,
            Install::Fuel(fuel) => self.fuel = fuel,
            Install::Destinations(destinations) => self.destinations = destinations,
            Install::Searchable(searchable) => self.searchable = searchable,
            Install::App { .. }
            | Install::Removal(_)
            | Install::Grants { .. }
            | Install::Curb { .. }
            | Install::Limits { .. }
            | Install::Sizes(_)
            | Install::Part(_)
            | Install::Assembly { .. }
            | Install::Preparation(_) => {}
        }
    }

    /// Appends each, in the order the fields are declared.
    ///
    /// # Errors
    ///
    /// When the destinations are too many to count.
    pub(crate) fn encode(&self, out: &mut Vec<u8>) -> Result<()> {
        self.writers.encode(out);
        self.fuel.encode(out);
        self.destinations.encode(out)?;
        self.searchable.encode(out);
        Ok(())
    }

    /// Reads what [`Settings::encode`] wrote off the front of `reader`.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            writers: Writers::decode(reader)?,
            fuel: Fuel::decode(reader)?,
            destinations: Destinations::decode(reader)?,
            searchable: Searchable::decode(reader)?,
        })
    }
}
