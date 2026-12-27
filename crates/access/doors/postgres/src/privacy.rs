//! Connections that nobody else can read.

/// Whether what a client says and is told is read by nobody else.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Privacy {
    /// It is encrypted, or goes from the machine to itself.
    Private,
    /// Whoever is on the way can read it.
    Open,
}
