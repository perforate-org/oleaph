//! Letting a client in, once it showed who it is.

use std::io;

use oleaph_crypto::{Principal, Trust};
use oleaph_storage::Deadline;
use oleaph_tls::Tls;

use crate::frame::Malformed;
use crate::guests::{Guests, PUBLIC, Rights, User};
use crate::line::Line;
use crate::pass::Pass;
use crate::privacy::Privacy;
use crate::refusal::{Refusal, State};
use crate::reply::Replies;
use crate::startup::Startup;

/// How a server meets those who connect.
#[derive(Debug)]
pub struct Guard {
    guests: Guests,
    tls: Option<Tls>,
}

impl Guard {
    /// It lets in `guests`, and encrypts by `tls`, if it can, what a client
    /// asks to have encrypted.
    #[must_use]
    pub const fn new(guests: Guests, tls: Option<Tls>) -> Self {
        Self { guests, tls }
    }

    /// How it encrypts, if it does.
    pub(crate) const fn tls(&self) -> Option<&Tls> {
        self.tls.as_ref()
    }

    /// What the client on `line`, of such `privacy`, may do that begins as
    /// `startup` says when it is `now`: `None` when it left before that was
    /// clear.
    ///
    /// It is asked for its pass only where nobody else can read that.
    pub(crate) async fn admit(
        &self,
        (line, privacy): (&mut Line, Privacy),
        startup: &Startup,
        now: Deadline,
    ) -> io::Result<Option<Result<Rights, Refusal>>> {
        let Guests::Known(known) = &self.guests else {
            return Ok(Some(Ok(Rights::Whole)));
        };
        let user = User::new(&startup.user);
        let who = if user.is_public() {
            None
        } else if privacy == Privacy::Open {
            return Ok(Some(Err(self.unencrypted())));
        } else {
            let mut replies = Replies::default();
            replies.ask_password();
            line.send(&mut replies).await?;
            let Some(password) = line.password().await? else {
                return Ok(None);
            };
            match holder(password, startup, now) {
                Ok(who) => Some(who),
                Err(refusal) => return Ok(Some(Err(refusal))),
            }
        };
        let rights = known.rights(who, &startup.database);
        Ok(Some(rights.ok_or_else(|| no_database(startup))))
    }

    /// Why a client may not show here who it is.
    fn unencrypted(&self) -> Refusal {
        let said = if self.tls.is_some() {
            "a pass is taken over TLS alone: connect with sslmode=verify-full"
        } else {
            "a pass is taken over TLS alone, or from the same machine, and this server has no certificate"
        };
        Refusal::new(State::Unauthorized, said)
    }
}

/// Who gave `password`, to connect as `startup` says when it is `now`.
fn holder(
    password: Result<String, Malformed>,
    startup: &Startup,
    now: Deadline,
) -> Result<Principal, Refusal> {
    let password = password.map_err(|Malformed| {
        let said = "a password is expected here, and none that long";
        Refusal::new(State::Protocol, said)
    })?;
    let trust = Trust::keys_only();
    let who = Pass::read(&password)
        .and_then(|pass| pass.holder(&startup.database, (now, &trust)))
        .map_err(|why| Refusal::new(State::BadPassword, why.to_string()))?;
    let user = &startup.user;
    if User::new(user).is(&who) {
        return Ok(who);
    }
    // A statement may ask who asks, and is told the truth.
    let said = format!(
        "the pass is of {who}, not of \"{user}\": connect as that user, or as \"{PUBLIC}\" without a pass"
    );
    Err(Refusal::new(State::BadPassword, said))
}

/// There is no database for one who begins as `startup` says. Whether there
/// is one for others, they are not told.
pub(crate) fn no_database(startup: &Startup) -> Refusal {
    let said = format!(
        "database \"{}\" does not exist, or is not open to you: a namespace is one",
        startup.database
    );
    Refusal::new(State::NoDatabase, said)
}
