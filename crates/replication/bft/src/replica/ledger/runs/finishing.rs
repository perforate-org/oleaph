//! Going on with the calls that waited, and what those that are done come to.

use oleaph_shard::Applied;
use oleaph_storage::{Abort, Call, Command, Deadline, Outcalled, Outcome, Unanswered, WriteBatch};

use super::apart::AsksApart as _;
use super::beginning::{Begins as _, Begun};
use super::handing::{Replies as _, Tells as _};
use crate::committee::Committee;
use crate::rejection::Fault;
use crate::replica::imports::moment;
use crate::replica::ledger::brought::Shares as _;
use crate::replica::ledger::{Ledger, Receipt, Tenant};
use crate::replica::rules::Disallowed;
use crate::replica::rules::apps::{Origin, replied};
use crate::replica::rules::shared::timetable::put_off;

/// What goes on with calls until they are done.
pub(in crate::replica::ledger) trait Finishes {
    /// Runs the calls that waited and may run now, by what the members of
    /// `committee` said they were answered, until the calls of the height burned
    /// `most`, and keeps the receipts of those that are done.
    ///
    /// # Errors
    ///
    /// As [`Ledger::advance`].
    fn go_on(&mut self, committee: &Committee, most: u64) -> Result<(), Fault>;

    /// Ends the calls that wait whose keys the shard gave away, or whose space
    /// left it.
    ///
    /// # Errors
    ///
    /// As [`Ledger::advance`].
    fn go_astray(&mut self) -> Result<(), Fault>;
}

/// Who hears what a call that waited came to.
trait Hears {
    /// Has the call that waited for `origin` made again at a later height: the
    /// timer of `tenant`, if it is for one, is looked at then. Whatever else had it
    /// made comes again by itself.
    fn put_back(&mut self, origin: &Origin, tenant: Option<Tenant>) -> Result<(), Fault>;

    /// Has `call`, which was answered something and then reached keys that are not
    /// here, go on across shards: whoever made it for `origin` is told so, if it was
    /// a client, and members make any other. It comes to nothing where it cannot.
    fn told_beyond(&mut self, origin: Origin, call: &Call, until: Deadline) -> Result<(), Fault>;

    /// Has whoever `origin` says told what `call`, which waited, came to, as
    /// `applied` says.
    fn told(&mut self, origin: Origin, call: &Call, applied: Applied) -> Result<(), Fault>;
}

impl Finishes for Ledger {
    fn go_on(&mut self, committee: &Committee, most: u64) -> Result<(), Fault> {
        if !self.apps.has_unfinished() {
            return Ok(());
        }
        let now = moment(self.receipts.now());
        self.apps.hear_answers(committee, now);
        while self.apps.burned() < most
            && let Some(halted) = self.apps.next_halted(now)
        {
            let Some(halted) = self.told_apart(halted) else {
                continue;
            };
            let tenant = halted.tenant();
            let (origin, call) = (halted.origin(), halted.call());
            let (goes_again, until) = (halted.goes_again(), halted.until());
            let begun = self.run_halted(halted)?;
            if let Some(tenant) = tenant {
                self.burn(tenant)?;
            }
            match begun {
                Begun::Came(Applied::Data(Outcome::Aborted(why)))
                    if goes_again && is_elsewhere(&why) =>
                {
                    self.put_back(&origin, tenant)?;
                }
                Begun::Came(Applied::Data(Outcome::Aborted(Abort::Ungraphed))) => {
                    self.told_beyond(origin, &call, until)?;
                }
                Begun::Came(applied) => self.told(origin, &call, applied)?,
                Begun::Full => self.put_back(&origin, tenant)?,
                Begun::Halted => {}
                Begun::Exhausted => return Ok(()),
            }
        }
        Ok(())
    }

    fn go_astray(&mut self) -> Result<(), Fault> {
        let here = self.state.shard().clone();
        for halted in self.apps.astray(self.state.kv(), &here)? {
            // What an app here sent went with its keys, and the shard that holds
            // them does the same for it: what it asked, it asks as the same again.
            let Some((id, expiry)) = halted.ingress() else {
                continue;
            };
            // One that asked is not to ask again on another shard.
            let receipt = if halted.has_asked() {
                Receipt::Data(Outcome::Aborted(halted.refusal()))
            } else if halted.tenant().is_some() {
                Receipt::Data(Disallowed::new("its space left the shard").outcome())
            } else {
                Receipt::Misrouted(here.clone())
            };
            self.keep(id, expiry, &receipt);
        }
        Ok(())
    }
}

impl Hears for Ledger {
    fn put_back(&mut self, origin: &Origin, tenant: Option<Tenant>) -> Result<(), Fault> {
        let (Origin::Timer(_), Some(tenant)) = (origin, tenant) else {
            return Ok(());
        };
        let later = moment(self.receipts.now()).next();
        put_off(self, (tenant, later), WriteBatch::new())
    }

    fn told_beyond(&mut self, origin: Origin, call: &Call, until: Deadline) -> Result<(), Fault> {
        let goes_on = self.proves() && self.leaves_apart(&origin, call, until);
        match origin {
            Origin::Ingress(..) if goes_on => {
                let beyond = Applied::Data(Outcome::Aborted(Abort::Ungraphed));
                self.told(origin, call, beyond)
            }
            Origin::Message(_) | Origin::Brought(_) | Origin::Answer(_) if goes_on => Ok(()),
            // Made again, it would ask for the same again.
            Origin::Ingress(..)
            | Origin::Apart(..)
            | Origin::Answer(_)
            | Origin::Message(_)
            | Origin::Brought(_)
            | Origin::Timer(_) => self.told(
                origin,
                call,
                Applied::Data(Outcome::Aborted(Abort::Wanting)),
            ),
        }
    }

    fn told(&mut self, origin: Origin, call: &Call, applied: Applied) -> Result<(), Fault> {
        match origin {
            Origin::Ingress(id, expiry) | Origin::Apart(id, expiry, _) => {
                self.keep(id, expiry, &Receipt::of(&applied));
            }
            Origin::Answer(id) => {
                if matches!(applied, Applied::Data(Outcome::Aborted(_))) {
                    let refused = Outcalled::replied(id, Err(Unanswered::Refused));
                    let _dropped = self.write(Command::Outcalled(refused))?;
                }
            }
            Origin::Message(sent) => {
                let reply = replied(applied).unwrap_or(Err(Unanswered::Refused));
                let _told = self.tell(Outcalled::replied(sent, reply))?;
            }
            Origin::Brought(sent) => {
                let _came = self.came((sent, call), applied);
            }
            Origin::Timer(key) => {
                let Some(area) = call.place() else {
                    return Ok(());
                };
                let (Some(timer), Some(tenant)) =
                    (self.state.kv().timer(area, &key)?, Tenant::placed(area))
                else {
                    return Ok(());
                };
                self.record(timer.gone())?;
                if let Some(letter) = timer.into_letter() {
                    self.reply(tenant, (key, letter), applied)?;
                }
            }
        }
        Ok(())
    }
}

/// Whether a call that came to nothing for `why` is to be made again, or is
/// another's to make, across shards.
const fn is_elsewhere(why: &Abort) -> bool {
    matches!(why, Abort::Ungraphed) || why.is_passing()
}
