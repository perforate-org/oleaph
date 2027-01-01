//! How soon a shard answers: a read with no message to the others, a write
//! in one round trip, and either once a replica is gone.

mod fast;
mod leases;
mod standstill;
