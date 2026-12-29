//! What a member answers those who let jobs put versions of its shard's apps,
//! and those who bring them.

use oleaph_bft::dag::{Host, Replica};
use oleaph_bft::{Delivered, Delivery, Pass};
use oleaph_jobs::PublisherId;
use oleaph_meta::{Enrolment, Standing};
use oleaph_shard::Applied;
use oleaph_storage::{Abort, Outcome};

use crate::remote::{Noted, Publishing, Reply};

/// The answer of `replica` to `asked`.
pub(super) async fn answer<H: Host>(replica: &Replica<H>, asked: Publishing) -> Reply {
    Reply::Noted(match asked {
        Publishing::Publishers(which) => Noted::Publishers(publishers(replica, which)),
        Publishing::Turn(app) => Noted::Turn(replica.turn(&app)),
        Publishing::History(app) => Noted::History(replica.history(&app)),
        Publishing::Lacking(pass) => Noted::Lacking(replica.lacked_for(Pass::new(pass))),
        Publishing::Delivery(delivery) => return deliver(replica, &delivery).await,
    })
}

/// How each publisher of the shard's apps stands, or the one called `which`.
fn publishers<H: Host>(
    replica: &Replica<H>,
    which: Option<PublisherId>,
) -> Vec<(PublisherId, Standing)> {
    let publishers = replica.publishers().into_iter();
    let asked = publishers.filter(|(id, _)| which.is_none_or(|which| which == *id));
    asked
        .map(|(id, enrolled)| {
            let app = enrolled.app().clone();
            let turn = replica.turn(&app);
            let enrolment = Enrolment::new(app, enrolled.publisher().clone());
            let enrolment = match enrolled.bucket() {
                Some(bucket) => enrolment.with_files(bucket.clone()),
                None => enrolment,
            };
            (id, Standing::new(enrolment, turn))
        })
        .collect()
}

/// Gives the shard `delivery`, and tells what it did with it.
async fn deliver<H: Host>(replica: &Replica<H>, delivery: &[u8]) -> Reply {
    let Ok(delivery) = Delivery::decode(delivery) else {
        return Reply::Failed("not what a job brings".to_owned());
    };
    match replica.deliver(&delivery).await {
        Ok(Delivered::Taken | Delivered::Applied(Applied::Data(Outcome::Committed(_)))) => {
            Reply::Noted(Noted::Taken)
        }
        Ok(Delivered::Applied(Applied::Data(Outcome::Aborted(
            why @ (Abort::Unstarted(_) | Abort::Outdated(_)),
        )))) => Reply::Noted(Noted::Refused(why.to_string())),
        Ok(Delivered::Refused(why)) => Reply::Noted(Noted::Refused(why.to_string())),
        Ok(Delivered::Applied(Applied::Data(outcome))) => Reply::Applied(outcome),
        Ok(other) => Reply::Failed(format!("the version came to {other:?}")),
        Err(error) => Reply::Failed(error.to_string()),
    }
}
