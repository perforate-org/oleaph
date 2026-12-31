//! The simulator's tests, in one binary: each links the whole database, and
//! compiles anew what is generic in it, so that a binary for each file took
//! ten times as long to build. They share no state, as nextest runs each
//! test in a process of its own.

mod assembly;
mod byzantine;
mod direct;
mod fast;
mod isolation;
mod layout;
mod leases;
mod live;
mod locks;
mod simulation;
mod standstill;
mod transactions;
