//! What a catalog holds beside its objects, each with a view of its own: the
//! uploads in parts, the vouchers, the places its buckets are copied to, and
//! what a copy reads of them.

pub(crate) mod contents;
pub(crate) mod copying;
pub(crate) mod multipart;
pub(crate) mod vouching;
