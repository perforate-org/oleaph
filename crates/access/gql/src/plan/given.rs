//! What a query asks that neither its parameters nor the graph say: what time
//! it is, and who asks. Whoever runs it gives these as parameters too.

/// The parameter that says what time it is, a time with its zone: a query
/// that asks for it has one answer wherever parts of it run.
pub const NOW: &str = "session.now";

/// The parameter that says who asks, a text.
pub const USER: &str = "session.user";
