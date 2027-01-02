//! Whom a shard believes about who made a call.

use std::borrow::Cow;

use oleaph_crypto::{Broken, Principal, Trust};
use oleaph_shard::Shard;
use oleaph_storage::{
    Call, Caller, DaemonName, Deadline, Face, FieldedState, Forged, Kept, Language, Random, face,
};
use oleaph_web::{Unproven, vouched};

use super::Disallowed;
use super::apps::Apps;
use super::calls::{NOT_LET_IN, UNHEARD};
use super::shared::Tenant;
use crate::order::Asked;

/// What a shard checks its callers with, the same on every replica: whose
/// keys count, and which space a request has to be to.
///
/// A node that takes a request in over HTTP signs the ingress that carries
/// its call, and so could name any caller. The call therefore carries the
/// request, which its caller signed, and the shard checks that itself.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Credence<'ledger> {
    trust: &'ledger Trust,
    /// The name of the space the shard is of, if its charter gives it one: a
    /// shard that has none takes no signed request to an app of its own.
    name: Option<&'ledger str>,
    /// The shard, and what it owes the handlers of its apps.
    owing: Option<(&'ledger Shard, &'ledger Apps)>,
    /// The shard, and what it keeps for its apps: the words that it heard.
    hearing: (&'ledger Shard, &'ledger Apps),
    /// What the ingress asks whose call it is to vouch for: it knows whether
    /// its user asks for that, once checked.
    asked: &'ledger Asked,
}

impl<'ledger> Credence<'ledger> {
    /// In what `trust` checks, of the space called `name`, to vouch for
    /// the call that `asked` makes, or for one that no ingress carries if it
    /// asks nothing. The shard is the one `hearing` names, with what it keeps for
    /// its apps.
    pub(crate) const fn new(
        trust: &'ledger Trust,
        name: Option<&'ledger str>,
        hearing: (&'ledger Shard, &'ledger Apps),
        asked: &'ledger Asked,
    ) -> Self {
        Self {
            trust,
            name,
            owing: None,
            hearing,
            asked,
        }
    }

    /// The same, which knows what `apps` of `shard` owe their handlers.
    pub(crate) const fn owing(self, shard: &'ledger Shard, apps: &'ledger Apps) -> Self {
        Self {
            owing: Some((shard, apps)),
            ..self
        }
    }

    /// As [`Credence::vouches`], of a call across shards. What the shard
    /// that holds its first key is to know, another shard asks for a proof
    /// of ([`grounds::heard`](super::grounds::heard)).
    pub(crate) fn vouches_apart(
        self,
        kv: &FieldedState,
        call: &Call,
        signed: (Principal, Deadline),
    ) -> Result<(), Disallowed> {
        let elsewhere = self
            .owing
            .is_some_and(|(here, _)| !here.keys().contains(&call.home()));
        if elsewhere && (call.is_by_shard() || call.answers().is_some()) {
            return Ok(());
        }
        self.takes(kv, call, signed)
    }

    /// As [`Credence::vouches`], of a call that `sender` signed the ingress
    /// of; and it is of the daemon it names, if `kv` lets one in that signs
    /// as `sender`.
    pub(crate) fn takes(
        self,
        kv: &FieldedState,
        call: &Call,
        (sender, now): (Principal, Deadline),
    ) -> Result<(), Disallowed> {
        if let Some(as_given) = self.as_given(kv, call) {
            return as_given;
        }
        match call.by_daemon() {
            Some(daemon) if call.proof().is_none() => {
                if let_in(kv, call, daemon) == Some(sender) {
                    Ok(())
                } else {
                    Err(Disallowed::new(NOT_LET_IN))
                }
            }
            Some(_) | None => self.vouches(kv, call, now),
        }
    }

    /// Whether `call` is as it may be made where a shard gives random values:
    /// `None` when that is for what brought it to say.
    ///
    /// One that says what it was answered is the one that the shard had asked for
    /// that, and owes it. One that says it has a value is the one that the shard owes, whoever makes
    /// it: the shard has it run. Once it ran, whoever may make it, or knows the
    /// value, is told what it came to. And one that the same brought runs with
    /// that value or not at all, or its caller would have a choice.
    fn as_given(self, kv: &FieldedState, call: &Call) -> Option<Result<(), Disallowed>> {
        let (_, apps) = self.owing?;
        if call.answers().is_some() {
            let owed = apps.owes(kv, call);
            return Some(owed.then_some(()).ok_or_else(|| Disallowed::new(UNHEARD)));
        }
        let is_given = matches!(call.draw(), Some(Random::Given(_)));
        if is_given && apps.owes(kv, call) {
            return Some(Ok(()));
        }
        if is_given && !kv.has_run(call) {
            return Some(Err(Disallowed::new(
                "the shard gave the call no such value",
            )));
        }
        if is_given && call.is_known_by_its_draw() {
            return Some(Ok(()));
        }
        let is_another = !is_given && !call.awaits_draw() && apps.given(call).is_some();
        is_another.then(|| {
            Err(Disallowed::new(
                "the shard gave the call a value to draw of",
            ))
        })
    }

    /// Checks at `now` that the request `call` carries is its caller's, to
    /// an app installed in `kv`, and asks for this very call; or, when it
    /// carries none, that it hands a handler of an app the answer or the
    /// message it is owed.
    pub(crate) fn vouches(
        self,
        kv: &FieldedState,
        call: &Call,
        now: Deadline,
    ) -> Result<(), Disallowed> {
        if call.proof().is_none() {
            let owed = self.owing.is_some_and(|(_, apps)| apps.owes(kv, call));
            let not_its = "a writer may not deliver a message or an answer";
            return owed.then_some(()).ok_or_else(|| Disallowed::new(not_its));
        }
        // One of those that share the shard goes by a name of its own.
        let of_area = |area| Tenant::placed(area).and_then(|tenant| tenant.named(kv));
        let name = call
            .place()
            .map_or_else(|| self.name.map(Cow::Borrowed), of_area);
        let name = name.ok_or_else(|| Disallowed::new("the space has no name to sign for"))?;
        let (here, apps) = self.hearing;
        let trust = apps.trusting(self.trust, call, (here, kv));
        let (to, when) = ((&*name, met(kv, call, now)), (now, &*trust));
        let by_user = match call.by_daemon() {
            Some(daemon) => {
                let principal = let_in(kv, call, daemon);
                let principal = principal.ok_or_else(|| Disallowed::new(NOT_LET_IN))?;
                // Its request says who signed it, not what a space calls them.
                let signers = call.clone().by(Caller::Principal(principal));
                vouched(&signers, to, when)
            }
            None => self.asked.is_by_user(call, to, when),
        };
        by_user.map_err(|unproven| match unproven {
            Unproven::Forged(Forged::Expiry) => Disallowed::expired(unproven),
            Unproven::Forged(Forged::Broken(Broken::Unheard)) => Disallowed::unheard(unproven),
            Unproven::Forged(_) | Unproven::Unsigned | Unproven::Another | _ => {
                Disallowed::new(unproven)
            }
        })
    }
}

/// Who `daemon`, which `call` says it is by, signs as, if the space whose app
/// it calls lets it in: whichever the shard itself does, one that shares it says
/// so of its own.
fn let_in(kv: &FieldedState, call: &Call, daemon: &DaemonName) -> Option<Principal> {
    match call.place() {
        Some(area) => {
            let apps = kv.installed(area).ok()?;
            apps.outsiders().principal(daemon)
        }
        None => kv.outsiders().principal(daemon),
    }
}

/// How the app `call` runs in `kv` at `now` meets the web.
fn met(kv: &FieldedState, call: &Call, now: Deadline) -> Face {
    let kept = kv.resolve(call, now).ok().and_then(Result::ok);
    match kept.as_ref().and_then(Kept::running) {
        Some(body) => face(Language::Wasm, body),
        // A call that cannot run is taken for what it says it is: it comes
        // to why it cannot, whoever made it.
        None if call.is_web() => Face::Handler,
        None => Face::Procedures,
    }
}
