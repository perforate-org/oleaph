//! What a member answers those who let jobs put versions of its shard's apps,
//! and those who bring them.

use std::fmt::Display;

use oleaph_bft::dag::{Host, Replica};
use oleaph_bft::{
    Consignment, Delivered, Delivery, Disallowed, Enrolled, Pass, Publishers, Tenant,
};
use oleaph_jobs::PublisherId;
use oleaph_meta::{Enrolment, Standing};
use oleaph_shard::Applied;
use oleaph_storage::{Abort, AppName, Barred, Outcome, Prefix};

use super::apps::there;
use crate::remote::{Noted, Publishing, Reply};

/// The answer of `replica` to `asked`.
pub(super) async fn answer<H: Host>(replica: &Replica<H>, asked: Publishing) -> Reply {
    Reply::Noted(match asked {
        Publishing::Publishers(which) => {
            Noted::Publishers(standings(&replica.publishers(), which, |app| {
                replica.turn(app)
            }))
        }
        Publishing::Turn(app) => Noted::Turn(replica.turn(&app)),
        Publishing::History(app) => return historic(replica, (None, &app)),
        Publishing::Lacking(pass) => Noted::Lacking(replica.lacked_for(Pass::new(pass))),
        Publishing::Delivery(delivery) => return deliver(replica, &delivery).await,
    })
}

/// The answer of `replica` to `asked` of the apps of the space of `area`, which
/// shares the shard.
pub(super) async fn within<H: Host>(
    replica: &Replica<H>,
    area: &Prefix,
    asked: Publishing,
) -> Reply {
    if let Err(refused) = there(replica, area).await {
        return refused;
    }
    if let Publishing::Delivery(step) = asked {
        let step = Consignment::decode(&step).ok();
        let Some((tenant, step)) = Tenant::placed(area).zip(step) else {
            return garbled();
        };
        return became(replica.consign(tenant, step).await);
    }
    if let Publishing::History(app) = asked {
        return historic(replica, (Some(area), &app));
    }
    let Ok(roster) = replica.roster(area) else {
        return Reply::Failed("the publishers of the space do not read".to_owned());
    };
    let turn = |app: &AppName| roster.turn(app);
    Reply::Noted(match asked {
        Publishing::Publishers(which) => {
            Noted::Publishers(standings(roster.publishers(), which, turn))
        }
        Publishing::Turn(app) => Noted::Turn(turn(&app)),
        Publishing::Lacking(_) | Publishing::History(_) | Publishing::Delivery(_) => {
            Noted::Lacking(None)
        }
    })
}

/// The newest changes of the versions of an app, as `replica` holds of the space
/// of an area, or of the shard's own.
fn historic<H: Host>(replica: &Replica<H>, app: (Option<&Prefix>, &AppName)) -> Reply {
    replica.history(app).map_or_else(
        |_| Reply::Failed("the history of the app does not read".to_owned()),
        |told| Reply::Noted(Noted::History(told)),
    )
}

/// How each of `publishers` stands, or the one called `which`, where the live
/// version of an app changed as often as `turn` says.
fn standings(
    publishers: &Publishers,
    which: Option<PublisherId>,
    turn: impl Fn(&AppName) -> u64,
) -> Vec<(PublisherId, Standing)> {
    let standing = |enrolled: &Enrolled| {
        let app = enrolled.app().clone();
        let turn = turn(&app);
        let enrolment = Enrolment::new(app, enrolled.publisher().clone());
        let enrolment = match enrolled.bucket() {
            Some(bucket) => enrolment.with_files(bucket.clone()),
            None => enrolment,
        };
        Standing::new(enrolment, turn)
    };
    let asked = publishers
        .iter()
        .filter(|(id, _)| which.is_none_or(|which| which == *id));
    asked
        .map(|(id, enrolled)| (id, standing(enrolled)))
        .collect()
}

/// Gives the shard `delivery`, and tells what it did with it.
async fn deliver<H: Host>(replica: &Replica<H>, delivery: &[u8]) -> Reply {
    match Delivery::decode(delivery) {
        Ok(delivery) => became(replica.deliver(delivery).await),
        Err(_) => garbled(),
    }
}

fn garbled() -> Reply {
    Reply::Failed("not what a job brings".to_owned())
}

/// What whoever brought the shard something is told that it did with it.
fn became<E: Display>(delivered: Result<Delivered, E>) -> Reply {
    match delivered {
        Ok(Delivered::Taken | Delivered::Applied(Applied::Data(Outcome::Committed(_)))) => {
            Reply::Noted(Noted::Taken)
        }
        Ok(Delivered::Applied(Applied::Data(Outcome::Aborted(
            why @ (Abort::Unstarted(_) | Abort::Outdated(_)),
        )))) => Reply::Noted(Noted::Refused(why.to_string())),
        Ok(Delivered::Refused(why)) => refused(&why),
        Ok(Delivered::Applied(Applied::Data(outcome))) => Reply::Applied(outcome),
        Ok(other) => Reply::Failed(format!("the version came to {other:?}")),
        Err(error) => Reply::Failed(error.to_string()),
    }
}

/// What whoever brought something is told that the shard did not take for
/// `why`.
fn refused(why: &Disallowed) -> Reply {
    if let Outcome::Aborted(spent @ Abort::Barred(Barred::Spent)) = why.outcome() {
        // It would take it in a while.
        return Reply::Refused(spent);
    }
    Reply::Noted(Noted::Refused(why.to_string()))
}
