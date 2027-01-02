//! Whom a server lets in, and over what.

use std::io;

use oleaph_doors::Guest;
use oleaph_tls::Tls;

use crate::connection::Guests;

/// The first byte of a client that begins to encrypt (RFC 8446, 5.1), with
/// which no request starts.
const HANDSHAKE: u8 = 0x16;

/// How a server meets those who connect.
#[derive(Debug, Clone)]
pub struct Guard {
    guests: Guests,
    tls: Option<Tls>,
}

/// How a client is spoken with.
#[derive(Debug)]
pub(super) enum Over<'guard> {
    /// Encrypted so, as it begins to.
    Tls(&'guard Tls),
    /// As it is.
    Plain,
    /// Not at all: others would read what it shows.
    Nothing,
}

impl Guard {
    /// It lets in `guests`, and encrypts by `tls`, if it can.
    #[must_use]
    pub const fn new(guests: Guests, tls: Option<Tls>) -> Self {
        Self { guests, tls }
    }

    /// Whom it lets in.
    pub(super) const fn guests(&self) -> &Guests {
        &self.guests
    }

    /// How to speak with `guest`, once that is clear.
    ///
    /// Only from this machine is it let be plain where there is a certificate,
    /// or where it has something to show: a client that is set up wrong says
    /// so at once, rather than hand its password to whoever is on the way.
    pub(super) async fn over(&self, guest: &Guest) -> io::Result<Over<'_>> {
        if let Some(tls) = &self.tls
            && guest.first().await? == Some(HANDSHAKE)
        {
            return Ok(Over::Tls(tls));
        }
        let is_open = self.tls.is_none() && matches!(self.guests, Guests::Anyone);
        Ok(if is_open || guest.is_local() {
            Over::Plain
        } else {
            Over::Nothing
        })
    }
}
