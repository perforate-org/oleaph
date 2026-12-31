//! Logs in the words of OpenTelemetry: as the JSON of its protocol, [OTLP],
//! for the [`Collector`] that whoever looks after an app sends them to, or for
//! a file that such a program reads later.
//!
//! Each line that a call printed is a record, and so is what the call came
//! to. All of them carry the number of the request as the id of a trace, so
//! that whatever shows them puts together what one request led to. A record
//! may be sent twice, as when an answer is lost: the attribute
//! `log.record.uid` is the same then.
//!
//! [OTLP]: https://opentelemetry.io/docs/specs/otlp/

mod collector;
mod record;

pub use collector::{BadHeaders, Collector, Headers, Taken, Untaken};
pub use record::{Call, Origin, request, zipped};
