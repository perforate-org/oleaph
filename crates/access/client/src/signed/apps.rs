//! What a member of a shard's committee tells of apps: of the shard's own, and
//! of those of the spaces that share it.
//!
//! A space that moved away, or was erased, has left versions behind it that
//! the member could still read. What the member told of those would pass for
//! what the space is now, so it tells of an area's apps only as of a version
//! at which the space was there.

use oleaph_bft::dag::{Host, Replica};
use oleaph_bft::{Disallowed, Residence, Tenant};
use oleaph_consensus::Replicated;
use oleaph_storage::{
    Abort, AppName, Barred, Command, Digest, Lacked, Outcome, Packed, Prefix, Searched, Version,
};

use crate::remote::{Call, Ground, Live, Parted, Parting, Reply, answer, propose, query};

/// The app a body is the next version of: of an area, or the shard's own.
type Next<'app> = Option<(Option<&'app Prefix>, &'app AppName)>;

/// A replica that keeps the bodies of apps, those of its shard and those of
/// the spaces that share it.
pub(crate) trait Houses: Replicated {
    /// As [`Replica::vouches`].
    ///
    /// # Errors
    ///
    /// Why it does not.
    fn vouches(&self, call: &oleaph_storage::Call) -> Result<(), Disallowed>;

    /// As [`Replica::lacked`].
    fn lacked(&self, next: Next<'_>, parts: &[Digest]) -> Vec<Lacked>;

    /// As [`Replica::part`].
    fn part(&self, digest: Digest) -> Option<Packed>;
}

impl<H: Host> Houses for Replica<H> {
    fn vouches(&self, call: &oleaph_storage::Call) -> Result<(), Disallowed> {
        Self::vouches(self, call)
    }

    fn lacked(&self, next: Next<'_>, parts: &[Digest]) -> Vec<Lacked> {
        Self::lacked(self, next, parts)
    }

    fn part(&self, digest: Digest) -> Option<Packed> {
        Self::part(self, digest)
    }
}

/// The answer of `replica` to `call`, a query of an app, a question about some,
/// a read whose answer is to be kept up to date, or a call or a script to run,
/// which may turn out to write nothing.
pub(crate) async fn told_of<R: Houses>(replica: &R, call: Call) -> Reply {
    match call {
        Call::Query(query) => match query.vouched(|asked| replica.vouches(asked)) {
            Ok(()) => match housed(replica, query.place(), query.at()).await {
                Ok(()) => answer(replica, Call::Query(query)).await,
                Err(refused) => refused,
            },
            Err(why) => unvouched(&why),
        },
        Call::Live(live) => match live.vouched(|asked| replica.vouches(asked)) {
            Ok(()) => lived(replica, *live).await,
            Err(Some(why)) => unvouched(&why),
            Err(None) => Reply::Failed("who calls has to have signed it".to_owned()),
        },
        Call::Within(area, asked) => within(replica, &area, *asked).await,
        Call::Propose(command) => run(replica, command).await,
        Call::Parting(Parting::Lacking { app, parts }) => {
            let next = app.as_ref().map(|app| (None, app));
            Reply::Parted(Parted::Lacking(replica.lacked(next, &parts)))
        }
        Call::Parting(Parting::Held(digest)) => Reply::Parted(Parted::Held(replica.part(digest))),
        other @ (Call::Begin | _) => answer(replica, other).await,
    }
}

/// What `command`, a call or a script, comes to at `replica`.
///
/// A member answers one that writes nothing on its own. Of a space that is not
/// there it has no more than what is left of it, so the shard says what it
/// comes to: that the space is not there, unless this member is behind.
async fn run<R: Houses>(replica: &R, command: Command) -> Reply {
    if let Some(tenant) = Tenant::of(&command) {
        let at = match answer(replica, Call::Begin).await {
            Reply::Begun { at, .. } => at,
            other @ (Reply::Map { .. } | _) => return other,
        };
        if housed(replica, Some(&tenant.prefix()), at).await.is_err() {
            return propose(replica, command).await;
        }
    }
    answer(replica, Call::Propose(command)).await
}

/// The answer of `replica` to `asked` of the apps of `area`, once it can tell
/// it.
async fn within<R: Houses>(replica: &R, area: &Prefix, asked: Call) -> Reply {
    if let Call::Parting(Parting::Lacking { app, parts }) = asked {
        // Whoever brings the shard a space asks this before it is there.
        let next = app.as_ref().map(|app| (Some(area), app));
        return Reply::Parted(Parted::Lacking(replica.lacked(next, &parts)));
    }
    if let Err(refused) = there(replica, area).await {
        return refused;
    }
    match asked {
        Call::Face(shown) => query::face(replica, Some(area), &shown).await,
        Call::Editions(app) => query::editions(replica, Some(area), app).await,
        Call::Parting(_) | _ => Reply::Failed("no area of a shard tells that".to_owned()),
    }
}

/// Whether the space whose area of the shard of `replica` is `area` is there.
///
/// # Errors
///
/// What whoever asks its apps is told instead.
pub(super) async fn there<R: Replicated>(replica: &R, area: &Prefix) -> Result<(), Reply> {
    match answer(replica, Call::Begin).await {
        Reply::Begun { at, .. } => housed(replica, Some(area), at).await,
        other @ (Reply::Map { .. } | _) => Err(other),
    }
}

/// Whether the space whose area of the shard of `replica` is `area` was there
/// as of version `at`, or none is asked of.
///
/// # Errors
///
/// What whoever asks its apps is told instead.
async fn housed<R: Replicated>(
    replica: &R,
    area: Option<&Prefix>,
    at: Version,
) -> Result<(), Reply> {
    let Some(area) = area else {
        return Ok(());
    };
    let key = Tenant::placed(area).ok_or_else(unallowed)?.record();
    let record = match answer(replica, Call::Get { at, key }).await {
        Reply::Value(record) => record,
        other @ (Reply::Map { .. } | _) => return Err(other),
    };
    is_there(record.as_deref())
}

/// The answer of `replica` to `live`, which may be of the app of an area: that
/// is there no more once the shard keeps no word of the space.
async fn lived<R: Houses>(replica: &R, live: Live) -> Reply {
    let ground = match live.place().map(Tenant::placed) {
        None => None,
        Some(None) => return unallowed(),
        Some(Some(tenant)) => Some(Ground::new(tenant.record(), is_there)),
    };
    live.answer_on(replica, Searched::NONE, ground).await
}

/// What whoever calls an app is told when the shard does not take the request as
/// theirs for `why`.
pub(super) fn unvouched(why: &Disallowed) -> Reply {
    if let Outcome::Aborted(unheard @ Abort::Barred(Barred::Unheard)) = why.outcome() {
        // It would take it once it heard the app that signed them in.
        return Reply::Refused(unheard);
    }
    Reply::Failed(why.to_string())
}

const fn unallowed() -> Reply {
    Reply::Refused(Abort::Barred(Barred::Unallowed))
}

/// Whether a space is there of which a shard keeps `record`.
///
/// # Errors
///
/// What whoever asks its apps is told instead.
fn is_there(record: Option<&[u8]>) -> Result<(), Reply> {
    let residence = record.and_then(|record| Residence::from_bytes(record).ok());
    let is_there = residence.is_some_and(|residence| residence.there().is_some());
    is_there.then_some(()).ok_or_else(unallowed)
}
