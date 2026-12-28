//! Runs a resident program, where the system can end it with all it started.

#[cfg(unix)]
mod elsewhere;
#[cfg(unix)]
mod resident;

#[cfg(unix)]
pub use resident::run;

/// Refuses: a program whose state could not be written has to end with all
/// it started before another takes its place, and Lenticel does that by
/// Unix's process groups.
///
/// # Errors
///
/// Always, as [`NodeError::Unresident`](crate::NodeError::Unresident).
#[cfg(not(unix))]
#[expect(
    clippy::unused_async,
    reason = "called as the one that runs the program is"
)]
pub async fn run(_resident: &crate::args::Resident) -> Result<(), crate::NodeError> {
    Err(crate::NodeError::Unresident)
}
