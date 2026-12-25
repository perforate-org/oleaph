//! What a catalog holds beside its objects, each with a view of its own: the
//! uploads in parts, the vouchers, and the places its buckets are copied to.

pub(crate) mod copying;
pub(crate) mod multipart;
pub(crate) mod vouching;
