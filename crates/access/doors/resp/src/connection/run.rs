//! How commands that touch keys run: many in a row at once, as far as there
//! is room for what they read, and the rest a few or one at a time.

mod fetch;
mod indexed;
mod row;
mod settle;
mod whole;

use std::collections::BTreeMap;
use std::sync::Arc;

use futures_util::future::join_all;
use oleaph_client::{Error, Watched};
use oleaph_doors::Load;
use oleaph_storage::{Abort, Access, Failure, Op, Script, group};

pub(super) use self::fetch::Fetch;
pub(super) use self::fetch::Miss;
use self::fetch::Reach;
pub(crate) use self::row::Answered;
#[cfg(test)]
pub(super) use self::row::MOST_ROW;
pub(super) use self::row::{Job, Row};
pub(super) use self::settle::{moved, store};
#[cfg(test)]
pub(super) use self::whole::MOST_PAGES;
pub(super) use self::whole::{keys, page};
use super::plan::{self, Plan, Read};
use crate::keyspace::Keyspace;
use crate::refusal::Refusal;
use crate::reply::Reply;

/// How many times fewer commands run at once where those that did need more
/// room than there was.
const FEWER: usize = 8;

/// How many at once are too many: at most so many may run instead.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Narrower(usize);

/// The keys as one connection's commands run on them.
#[derive(Debug)]
pub(super) struct Runner<'keys, K> {
    keyspace: &'keys K,
    /// What who runs them may do, if anything.
    access: Option<Access>,
    /// Whom what they read is counted for.
    whose: &'keys Load,
}

impl<K> Clone for Runner<'_, K> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<K> Copy for Runner<'_, K> {}

impl<'keys, K: Keyspace> Runner<'keys, K> {
    /// Runs commands on `keyspace` of who has `access` to it, and counts what
    /// they read for the one that `whose` counts for.
    pub(super) const fn new(
        (keyspace, access): (&'keys K, Option<Access>),
        whose: &'keys Load,
    ) -> Self {
        Self {
            keyspace,
            access,
            whose,
        }
    }

    /// Reads for one command, which may find as much as there is room for.
    pub(super) fn fetch(self) -> Fetch<'keys, K> {
        self.reaching(Reach::Far)
    }

    fn reaching(self, reach: Reach) -> Fetch<'keys, K> {
        Fetch::new((self.keyspace, self.access), self.whose.another(), reach)
    }

    /// Runs some of `row`, and gives what was answered to the first of it: with
    /// fewer at once until one was.
    ///
    /// Plans run together on each shard they lie on, and on several shards
    /// at once, as a pipeline asks nothing more of them, rather than as one
    /// transaction across the shards. Reads run at once, each on its own.
    pub(super) async fn advance(self, row: &mut Row) -> Vec<Answered> {
        let done = row.done();
        if !done.is_empty() {
            return done;
        }
        let mut stride = row.stride();
        while let 2.. = stride {
            self.pass(row).await;
            let ran = row.done();
            if !ran.is_empty() {
                return ran;
            }
            stride = fewer(stride).min(row.stride());
        }
        if let Some((place, job)) = row.first() {
            let mut fetch = self.fetch();
            let reply = one(&mut fetch, &job).await.unwrap_or_else(Reply::from);
            let load = Arc::new(fetch.into_load());
            row.answer(place, Answered::holding(reply, &load));
        }
        row.done()
    }

    /// Runs those of `row` that are to run now, each group of them at once.
    async fn pass(self, row: &mut Row) {
        let due: Vec<(usize, Job)> = row.due().map(|(place, job)| (place, job.clone())).collect();
        let stride = row.stride();
        let groups = self.groups(due);
        let ran = join_all(groups.into_iter().map(|group| async move {
            let (places, jobs): (Vec<_>, Vec<_>) = group.into_iter().unzip();
            (places, self.group(&jobs, stride).await)
        }))
        .await;
        for (places, answered) in ran {
            match answered {
                Ok(answered) => row.answer_all(places.into_iter().zip(answered)),
                Err(Narrower(narrower)) => row.narrow(narrower),
            }
        }
    }

    /// Those of `due` that run as one: the plans on each shard, or all of
    /// them where one lies on several, and each read alone.
    fn groups(self, due: Vec<(usize, Job)>) -> Vec<Vec<(usize, Job)>> {
        let mut plans = BTreeMap::new();
        let mut groups = Vec::new();
        for (place, job) in due {
            match job {
                Job::Plan(plan) => {
                    let _none = plans.insert(place, plan);
                }
                read @ Job::Read(_) => groups.push(vec![(place, read)]),
            }
        }
        let placed = plan::by_shard(plans.values(), |key| self.keyspace.shard(key));
        let mut shards: BTreeMap<_, Vec<_>> = BTreeMap::new();
        for (at, (place, plan)) in plans.into_iter().enumerate() {
            let shard = placed.as_ref().and_then(|placed| placed.get(at).copied());
            shards
                .entry(shard)
                .or_default()
                .push((place, Job::Plan(plan)));
        }
        groups.extend(shards.into_values());
        groups
    }

    /// Runs `jobs` as one, of `stride` that run at once: what each was
    /// answered.
    async fn group(self, jobs: &[Job], stride: usize) -> Result<Vec<Answered>, Narrower> {
        let fewer = Narrower(fewer(stride));
        let mut fetch = self.reaching(Reach::Near);
        let replies = if let [job] = jobs {
            match one(&mut fetch, job).await {
                Err(Refusal::Crowded) => return Err(fewer),
                replied => vec![replied],
            }
        } else {
            let plans: Vec<&Plan> = jobs.iter().filter_map(planned).collect();
            match together(&mut fetch, &plans).await {
                Ok(replies) => replies,
                Err(Miss::Crowded) => return Err(fewer),
                // Nothing was written: each runs on its own.
                Err(
                    Miss::Barred(_)
                    | Miss::Failed(Error::Scattered | Error::Refused(Abort::Failed(_))),
                ) => return Err(Narrower(1)),
                Err(Miss::Failed(error)) => plans
                    .iter()
                    .map(|_| Err(Refusal::from(error.clone())))
                    .collect(),
            }
        };
        let load = Arc::new(fetch.into_load());
        Ok(replies
            .into_iter()
            .map(|reply| Answered::holding(reply.unwrap_or_else(Reply::from), &load))
            .collect())
    }

    /// Whether this gateway takes a command on `keys`: refused when they
    /// fall in several slots, or their slot belongs to another gateway,
    /// where its gateway is a node of a cluster.
    pub(super) fn routed<'key>(
        self,
        keys: impl IntoIterator<Item = &'key [u8]>,
    ) -> Result<(), Refusal> {
        routed(self.keyspace, keys)
    }
}

/// [`Runner::routed`] on `keyspace`.
fn routed<'key>(
    keyspace: &impl Keyspace,
    keys: impl IntoIterator<Item = &'key [u8]>,
) -> Result<(), Refusal> {
    let Some(cluster) = keyspace.cluster() else {
        return Ok(());
    };
    let mut slots = keys.into_iter().filter_map(group::slot);
    let Some(slot) = slots.next() else {
        return Ok(());
    };
    if slots.any(|other| other != slot) {
        return Err(Refusal::CrossSlot);
    }
    cluster.moved(slot).map_or(Ok(()), Err)
}

/// How many run at once after `stride` were too many.
fn fewer(stride: usize) -> usize {
    stride.checked_div(FEWER).unwrap_or(1)
}

const fn planned(job: &Job) -> Option<&Plan> {
    match job {
        Job::Plan(plan) => Some(plan),
        Job::Read(_) => None,
    }
}

/// `ops` as one script.
pub(super) fn script(ops: impl IntoIterator<Item = Op>) -> Script {
    ops.into_iter().fold(Script::new(), Script::then)
}

/// Runs `plans`, two or more, as one: when they only read, at one version;
/// otherwise in one script, in order.
async fn together<K: Keyspace>(
    fetch: &mut Fetch<'_, K>,
    plans: &[&Plan],
) -> Result<Vec<Result<Reply, Refusal>>, Miss> {
    let plans = plans.iter().copied();
    Ok(if let Some(keys) = plan::reads(plans.clone()) {
        plan::replies_read(plans, fetch.get_all(&keys).await?)
    } else if let Some(batch) = plan::writes(plans.clone()) {
        fetch.write(batch).await?;
        plan::replies_ran(plans, &[])
    } else {
        let ran = fetch.run(script(plans.clone().flat_map(Plan::ops))).await?;
        plan::replies_ran(plans, &ran)
    })
}

/// Runs `plans` as one transaction, if what was `watched` stands: what
/// `EXEC` replies.
pub(super) async fn transaction<K: Keyspace>(
    fetch: &mut Fetch<'_, K>,
    plans: &[Plan],
    watched: Option<Watched>,
) -> Reply {
    let script = script(plans.iter().flat_map(Plan::ops));
    let ran = match watched {
        Some(watched) => fetch.run_watching(script, watched).await,
        None => fetch.run(script).await,
    };
    match ran {
        Ok(answers) => Reply::Array(
            plan::replies_ran(plans.iter(), &answers)
                .into_iter()
                .map(|reply| reply.unwrap_or_else(Reply::from))
                .collect(),
        ),
        Err(Miss::Failed(error)) if error.is_outdated() => Reply::NilArray,
        Err(miss) => Refusal::from(miss).into(),
    }
}

/// Runs `job` on its own.
async fn one<K: Keyspace>(fetch: &mut Fetch<'_, K>, job: &Job) -> Result<Reply, Refusal> {
    match job {
        Job::Plan(plan) => plan_alone(fetch, plan).await,
        Job::Read(read) => read_alone(fetch, read).await,
    }
}

/// Runs `plan` on its own.
pub(super) async fn plan_alone<K: Keyspace>(
    fetch: &mut Fetch<'_, K>,
    plan: &Plan,
) -> Result<Reply, Refusal> {
    let alone = std::iter::once(plan);
    if let Some(keys) = plan::reads(alone.clone()) {
        return match fetch.get_all(&keys).await {
            Ok(values) => plan.reply_read(values),
            // To know that they are there, their values need not come here.
            Err(Miss::Crowded) => match plan.parts() {
                Some(parts) => in_parts(fetch, plan, parts).await,
                None => Err(Refusal::Crowded),
            },
            Err(miss) => Err(miss.into()),
        };
    }
    if let Some(batch) = plan::writes(alone) {
        fetch.write(batch).await?;
        return plan.reply_ran(&[]);
    }
    match fetch.run(script(plan.ops())).await {
        Ok(answers) => plan.reply_ran(&answers),
        // A command alone that would leave its bounds wrote nothing, as
        // `SET NX` on a key that holds one.
        Err(Miss::Failed(Error::Refused(Abort::Failed(Failure::OutOfBounds(_))))) => Ok(Reply::Nil),
        Err(Miss::Failed(Error::Scattered)) => {
            let parts = plan.parts().ok_or(Refusal::CrossSlot)?;
            in_parts(fetch, plan, parts).await
        }
        Err(miss) => Err(miss.into()),
    }
}

/// Runs `plan`, whose operations touch keys on several shards: the part on
/// each Redis key on its own, as `DEL` of several keys does.
async fn in_parts<K: Keyspace>(
    fetch: &mut Fetch<'_, K>,
    plan: &Plan,
    parts: Vec<Vec<Op>>,
) -> Result<Reply, Refusal> {
    let mut answers = Vec::with_capacity(plan.width());
    for part in parts {
        answers.extend(fetch.run(script(part)).await?);
    }
    plan.reply_ran(&answers)
}

/// Runs `read` on its own.
async fn read_alone<K: Keyspace>(fetch: &mut Fetch<'_, K>, read: &Read) -> Result<Reply, Refusal> {
    let prefixes: Vec<_> = read.names().map(group::prefix).collect();
    routed(fetch.keyspace(), prefixes.iter().map(Vec::as_slice))?;
    match read {
        Read::Whole(name, whole) => whole::whole(fetch, name, *whole).await,
        Read::Ranking(name, ask, reading) => {
            whole::ranking(fetch, name, ask.clone(), *reading).await
        }
        Read::Gather(names, combine, gathered) => {
            whole::gather(fetch, names, *combine, gathered.clone()).await
        }
        Read::Index(name, first, last, many) => {
            indexed::index(fetch, name, (*first, *last), *many).await
        }
        Read::Seek(name, value, seek) => indexed::seek(fetch, name, value, *seek).await,
    }
}

#[cfg(test)]
mod tests {
    use super::fewer;

    #[test]
    fn a_few_run_at_once_where_many_were_too_many() {
        assert_eq!([256, 64, 8, 7].map(fewer), [32, 8, 1, 0]);
    }
}
