//! The `OpenRaft` type configuration a replica runs with, bound to an
//! async runtime by [`declare_config!`](crate::declare_config).

use std::time::SystemTime;

use openraft::RaftTypeConfig;
use openraft::impls::ChangeMembers;

use oleaph_shard::Applied;
use oleaph_storage::Deadline;

use crate::proposal::Proposal;
use crate::types::{LeaderId, Membership, NodeId, Peer, Vote};

/// How a membership change is described.
pub type MembershipEdit = ChangeMembers<NodeId, Peer>;

/// What an entry carries.
pub type Payload = openraft::EntryPayload<Proposal, Membership>;
/// A Raft log entry.
pub type Entry = openraft::Entry<LeaderId, Payload>;
/// The wall clock a leader stamps its proposals with: the moment the
/// deadlines of values are judged by as the proposal applies.
pub trait Clock {
    /// The moment now.
    fn now() -> Deadline;
}

/// The moment now on this machine's wall clock: the [`Clock`] a
/// [`declare_config!`](crate::declare_config) without one uses.
#[must_use]
pub fn wall() -> Deadline {
    Deadline::of(SystemTime::now())
}

/// The `OpenRaft` settings a replica runs with: the library's defaults,
/// and reads that a leader's lease covers checked without a turn of the
/// Raft core's queue.
///
/// A replica reads by lease whatever the settings: this only saves the
/// queue's turn while the lease holds.
#[must_use]
pub fn settings() -> openraft::Config {
    openraft::Config {
        enable_local_lease_read: Some(true),
        ..openraft::Config::default()
    }
}

/// The `OpenRaft` type configurations a replica works with: every type is
/// fixed except the async runtime and the wall clock.
///
/// So the same replica runs on Tokio and the machine's clock in
/// production, and on a deterministic simulator and its clock in tests.
///
/// Declare one with [`declare_config!`](crate::declare_config).
pub trait Config:
    Clock
    + RaftTypeConfig<
        D = Proposal,
        R = Applied,
        NodeId = NodeId,
        Node = Peer,
        Term = u64,
        LeaderId = LeaderId,
        Vote = Vote,
        Membership = Membership,
        MembershipEdit = MembershipEdit,
        Payload = Payload,
        Entry = Entry,
    >
{
}

impl<C> Config for C where
    C: Clock
        + RaftTypeConfig<
            D = Proposal,
            R = Applied,
            NodeId = NodeId,
            Node = Peer,
            Term = u64,
            LeaderId = LeaderId,
            Vote = Vote,
            Membership = Membership,
            MembershipEdit = MembershipEdit,
            Payload = Payload,
            Entry = Entry,
        >
{
}

/// Declares a [`Config`] that runs on `$runtime`, and stamps proposals
/// with the moment `$clock` gives, or the machine's wall clock
/// ([`wall`](crate::wall)) when none is named.
///
/// ```
/// oleaph_raft::declare_config!(
///     /// Replicas on the deterministic simulator.
///     pub Simulated, openraft_rt_sim::SimRuntime
/// );
/// fn assert_config<C: oleaph_raft::Config>() {}
/// assert_config::<Simulated>();
/// ```
#[macro_export]
macro_rules! declare_config {
    ($(#[$meta:meta])* $vis:vis $name:ident, $runtime:ty) => {
        $crate::declare_config!($(#[$meta])* $vis $name, $runtime, $crate::wall);
    };
    ($(#[$meta:meta])* $vis:vis $name:ident, $runtime:ty, $clock:path) => {
        $crate::openraft::declare_raft_types!(
            $(#[$meta])*
            #[non_exhaustive]
            $vis $name:
                D = $crate::Proposal,
                R = $crate::Applied,
                NodeId = $crate::NodeId,
                Node = $crate::Peer,
                Term = u64,
                LeaderId = $crate::LeaderId,
                Vote = $crate::Vote,
                Membership = $crate::Membership,
                MembershipEdit = $crate::MembershipEdit,
                Payload = $crate::Payload,
                Entry = $crate::Entry,
                AsyncRuntime = $runtime,
        );

        impl $crate::Clock for $name {
            fn now() -> $crate::Deadline {
                $clock()
            }
        }
    };
}

#[cfg(test)]
mod tests {
    use super::settings;

    #[test]
    fn replicas_check_leases_outside_the_core() {
        let settings = settings();
        assert_eq!(settings.enable_local_lease_read, Some(true), "lease reads");
        assert!(settings.validate().is_ok(), "valid");
    }
}
