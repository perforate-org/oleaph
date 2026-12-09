//! Shard replication on `oleaph-cft`, OleaphDB's own Raft core, which
//! takes the place of openraft step by step: a shard's state as the
//! core's [`Machine`](oleaph_cft::Machine), and the orders its log holds.

#![cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "the replica on oleaph-cft that uses them comes next"
    )
)]

mod machine;
mod order;
