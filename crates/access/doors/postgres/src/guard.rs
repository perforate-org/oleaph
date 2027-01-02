//! Letting a client in, once it showed who it is.

use std::io;

use oleaph_crypto::{Principal, Trust};
use oleaph_passes::Pass;
use oleaph_storage::Deadline;
use oleaph_tls::Tls;

use crate::guests::{Guests, PUBLIC, Rights, User};
use crate::line::{Broken, Line};
use crate::privacy::Privacy;
use crate::refusal::{Refusal, State};
use crate::reply::Replies;
use crate::startup::Startup;

/// Why a client is not let in.
#[derive(Debug)]
pub(crate) struct TurnedAway {
    /// What it is told.
    refusal: Refusal,
    /// What those who look after the database are told, which holds nothing
    /// that the client gave.
    why: &'static str,
}

impl TurnedAway {
    /// What it is told, and what those who look after the database are.
    pub(crate) fn told(self) -> (Refusal, &'static str) {
        (self.refusal, self.why)
    }

    /// There is no database for one who begins as `startup` says. Whether
    /// there is one for others, they are not told.
    fn from_database(startup: &Startup) -> Self {
        Self {
            refusal: no_database(startup),
            why: "the database is not open to them",
        }
    }
}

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
    ) -> io::Result<Option<Result<Rights, TurnedAway>>> {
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
                Err(turned) => return Ok(Some(Err(turned))),
            }
        };
        let rights = known.rights(who, &startup.database);
        Ok(Some(
            rights.ok_or_else(|| TurnedAway::from_database(startup)),
        ))
    }

    /// Why a client may not show here who it is.
    fn unencrypted(&self) -> TurnedAway {
        let said = if self.tls.is_some() {
            "a pass is taken over TLS alone: connect with sslmode=verify-full"
        } else {
            "a pass is taken over TLS alone, or from the same machine, and this server has no certificate"
        };
        TurnedAway {
            refusal: Refusal::new(State::Unauthorized, said),
            why: "a pass is taken over TLS alone",
        }
    }
}

/// Who gave `password`, to connect as `startup` says when it is `now`.
fn holder(
    password: Result<String, Broken>,
    startup: &Startup,
    now: Deadline,
) -> Result<Principal, TurnedAway> {
    let password = password.map_err(|_broken| {
        let said = "a password is expected here, and none that long";
        TurnedAway {
            refusal: Refusal::new(State::Protocol, said),
            why: "no password was given",
        }
    })?;
    let trust = Trust::keys_only();
    let (who, _database) = Pass::read(&password)
        .and_then(|pass| pass.holder([startup.database.as_str()], (now, &trust)))
        .map_err(|invalid| TurnedAway {
            refusal: Refusal::new(State::BadPassword, invalid.to_string()),
            why: invalid.gist(),
        })?;
    let user = &startup.user;
    if User::new(user).is(&who) {
        return Ok(who);
    }
    // A statement may ask who asks, and is told the truth.
    let said = format!(
        "the pass is of {who}, not of \"{user}\": connect as that user, or as \"{PUBLIC}\" without a pass"
    );
    Err(TurnedAway {
        refusal: Refusal::new(State::BadPassword, said),
        why: "the pass is of someone else",
    })
}

/// What one is told who begins as `startup` says where there is no database
/// for them.
pub(crate) fn no_database(startup: &Startup) -> Refusal {
    let said = format!(
        "database \"{}\" does not exist, or is not open to you: a space is one",
        startup.database
    );
    Refusal::new(State::NoDatabase, said)
}
