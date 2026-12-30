//! What whoever asks about the versions of an app is told: which are kept,
//! which one was installed, and how the one goes on that is on its way to
//! everybody.

use std::time::{SystemTime, UNIX_EPOCH};

use oleaph_meta::{Rolling, Rollout, SpaceName, Steering};
use oleaph_rollout::{Evidence, Underway};
use oleaph_storage::{AppName, Deadline, Digest, Edition, Editions, Install, Others, Share};

use super::Unrecorded;
use crate::args::installation::Steer;

/// Asks through `send` what `steer` says of the version of `app` in `space`
/// that is on its way to everybody, and tells what became of it.
///
/// # Errors
///
/// Those of `send`, and when it did not do what it was asked, as
/// [`Unrecorded`] says.
pub(crate) async fn steered<E: From<Unrecorded>>(
    of: (&SpaceName, &AppName),
    steer: Steer,
    send: impl AsyncFn(Steering) -> Result<Rolling, E>,
) -> Result<String, E> {
    Ok(rolled(of, asked(steer, send).await?)?)
}

/// What the meta shard, asked through `send` what `steer` says, answers: it is
/// asked of the version that is on its way and the step that this is at just
/// now, where it is of one. None when none is.
async fn asked<E>(
    steer: Steer,
    send: impl AsyncFn(Steering) -> Result<Rolling, E>,
) -> Result<Option<Rolling>, E> {
    match steer {
        Steer::Tell => return send(Steering::Tell).await.map(Some),
        Steer::Begin(version, plan) => {
            return send(Steering::Begin(version, plan)).await.map(Some);
        }
        Steer::Next | Steer::Pace(_) | Steer::Abort => {}
    }
    let told = send(Steering::Tell).await?;
    let Rolling::Underway(_, rollout) = told else {
        return Ok((!matches!(told, Rolling::Settled(..))).then_some(told));
    };
    let turn = rollout.turn();
    let steering = match steer {
        Steer::Pace(pace) => Steering::Pace(turn, pace),
        Steer::Abort => Steering::Stop(turn),
        Steer::Next | _ => Steering::Next(turn, rollout.underway().nth()),
    };
    send(steering).await.map(Some)
}

/// What became of the version of `app` in `space`, `rolling` being what the
/// meta shard says: nothing when there is none that could be moved.
///
/// # Errors
///
/// When it did not do what it was asked, as [`Unrecorded`] says.
fn rolled(
    (space, app): (&SpaceName, &AppName),
    rolling: Option<Rolling>,
) -> Result<String, Unrecorded> {
    let Some(rolling) = rolling else {
        return Err(Unrecorded::Still(space.clone(), app.clone()));
    };
    Ok(match landed((space, app), rolling)? {
        Landed::Underway(rollout) => going(app, &rollout, now()),
        Landed::Settled(version) => settled(app, version),
    })
}

/// How far a new version of an app is that somebody steered.
pub(crate) enum Landed {
    /// Some people get it, or nobody yet.
    Underway(Rollout),
    /// None is on its way: everybody gets this one.
    Settled(Edition),
}

/// Where the version of `app` of `space` landed, as `rolling` says.
///
/// # Errors
///
/// When nothing was done with it, as [`Unrecorded`] says.
pub(crate) fn landed(
    (space, app): (&SpaceName, &AppName),
    rolling: Rolling,
) -> Result<Landed, Unrecorded> {
    match rolling {
        Rolling::Underway(_, rollout) => Ok(Landed::Underway(rollout)),
        Rolling::Settled(_, version) => Ok(Landed::Settled(version)),
        Rolling::Overtaken(_) => Err(Unrecorded::Moved(app.clone())),
        Rolling::Unkept(_) => Err(Unrecorded::Unkept(space.clone())),
        Rolling::Uncontrolled(_) => Err(Unrecorded::Uncontrolled(space.clone())),
        Rolling::Unrecorded(_) => Err(Unrecorded::Chartered(space.clone())),
        Rolling::Misfit(_, misfit) => Err(Unrecorded::Misfit(misfit)),
        Rolling::Unknown(unknown) => Err(Unrecorded::Unknown(unknown)),
        other => Err(Unrecorded::Unexpected(format!("{other:?}"))),
    }
}

/// `done`, which says that `install` was, with the version of the app it
/// brings or switches to, for whoever asked for it to know.
#[must_use]
pub(crate) fn naming(install: &Install, done: &str) -> String {
    let (app, digest) = if let Some((app, body, _)) = install.version() {
        (app, Digest::component(body))
    } else if let Install::Switch { app, digest } = install {
        (app, *digest)
    } else {
        return done.to_owned();
    };
    format!("{done}: version {} of {app}", Edition::of(digest))
}

/// The versions of an app that `kept` says are, a line each, the one it runs
/// first: what it is kept for ([`Role`](oleaph_storage::Role)), and the version.
#[must_use]
pub(crate) fn listed(kept: &Editions) -> String {
    kept.roles()
        .map(|(role, digest)| format!("{role} {}", Edition::of(digest)))
        .collect::<Vec<_>>()
        .join("\n")
}

/// The moment, by this machine's clock.
pub(crate) fn now() -> Deadline {
    let since = SystemTime::now().duration_since(UNIX_EPOCH);
    let nanos = u64::try_from(since.unwrap_or_default().as_nanos());
    Deadline::from_nanos(nanos.unwrap_or(u64::MAX))
}

/// How far the version of `app` is that `rollout` tells of, at `now`.
fn going(app: &AppName, rollout: &Rollout, now: Deadline) -> String {
    let versions = (rollout.version(), rollout.live());
    let way = on_its_way(app, versions, rollout.underway(), now);
    format!("{way}\n{}", seen(rollout))
}

/// Who gets the first of two versions of `app` at `now`, and who the other, and
/// when that changes, by how far it is `underway`.
pub(crate) fn on_its_way(
    app: &AppName,
    (version, live): (Edition, Edition),
    underway: &Underway,
    now: Deadline,
) -> String {
    let (share, next) = (underway.step().share(), underway.told(now));
    if share == Share::NOBODY {
        return format!(
            "ok: nobody gets version {version} of {app} yet, everybody {live}: \
             it is tried in the shadow\n{next}"
        );
    }
    format!(
        "ok: {share} of the people get version {version} of {app}, the others {live}\n\
         {next}"
    )
}

/// That everybody gets `version` of `app`.
pub(crate) fn settled(app: &AppName, version: Edition) -> String {
    format!("ok: everybody gets version {version} of {app}")
}

/// Whom the version that `rollout` tells of failed, and whom the one before,
/// and what to make of it.
fn seen(rollout: &Rollout) -> String {
    let tally = rollout.tally();
    let (new, old) = (tally.new_version(), tally.old_version());
    let share = rollout.underway().step().share();
    if share == Share::NOBODY {
        let shadowed = tally.in_shadow();
        return format!("people it would have failed so far: {shadowed}");
    }
    let judged = judged(rollout.others(), share, new.saturating_add(old));
    format!("people failed so far: {new} with it, {old} with the other{judged}")
}

/// What to make of `failed` people whom the versions failed while `share` of
/// all got the new one, and the `others` fail as told.
fn judged(others: Others, share: Share, failed: u32) -> &'static str {
    // Would it be stopped, had all of them got it?
    let most = Evidence::NONE.and(share, (failed, 0));
    match others {
        Others::Worse => "; the others fail more often than before it",
        Others::AsBefore if most.is_enough() => "",
        Others::AsBefore => "; too few to compare the two",
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use oleaph_meta::Space;
    use oleaph_storage::Debut;

    use super::*;

    #[test]
    fn whoever_steers_a_version_is_told_what_came_of_it() {
        let (space, app) = (SpaceName::default_name(), "shop".parse().unwrap());
        let of = (&space, &app);
        let founding = Space::founding();
        let version = "3fa85f64a1b2".parse().unwrap();
        let settled = rolled(of, Some(Rolling::Settled(founding, version)));
        assert_eq!(
            settled.unwrap(),
            "ok: everybody gets version 3fa85f64a1b2 of shop"
        );
        let nowhere = "nowhere".parse().unwrap();
        for (rolling, why) in [
            (None, "no version of shop is on its way in default"),
            (Some(Rolling::Overtaken(founding)), "shop has moved on"),
            (Some(Rolling::Unkept(founding)), "default has no such app"),
            (Some(Rolling::Uncontrolled(founding)), "controller"),
            (Some(Rolling::Unrecorded(founding)), "its controllers'"),
            (Some(Rolling::Unknown(nowhere)), "nowhere"),
        ] {
            let said = rolled(of, rolling).unwrap_err().to_string();
            assert!(said.contains(why), "{said}");
        }
    }

    #[test]
    fn whoever_steers_a_version_is_told_when_too_few_were_failed_to_judge() {
        let few = "; too few to compare the two";
        let some = "5%".parse().unwrap();
        assert_eq!(judged(Others::AsBefore, some, 0), few);
        assert_eq!(judged(Others::AsBefore, some, 1), few);
        assert_eq!(judged(Others::AsBefore, some, 100), "");
        let worse = "; the others fail more often than before it";
        assert_eq!(judged(Others::Worse, some, 100), worse);
    }

    #[test]
    fn the_versions_kept_are_listed_and_the_one_installed_is_named() {
        let digests = [b"a", b"b", b"c"].map(|body| Digest::component(body));
        let mut kept = Editions::new(digests[0]);
        kept.take(digests[1], Debut::Live);
        kept.take(digests[2], Debut::Trial);
        let [a, b, c] = digests.map(Edition::of);
        let shop = || "shop".parse().unwrap();
        assert_eq!(listed(&kept), format!("live {b}\nbefore {a}\ntried {c}"));
        let switch = Install::Switch {
            app: shop(),
            digest: digests[0],
        };
        assert_eq!(naming(&switch, "ok"), format!("ok: version {a} of shop"));
        let removal = Install::Removal(shop());
        assert_eq!(naming(&removal, "ok"), "ok");
    }

    #[test]
    fn the_clock_is_that_of_the_world() {
        let year = Duration::from_secs(365 * 24 * 60 * 60);
        assert!(now() > Deadline::from_nanos(0).after(year.saturating_mul(50)));
    }
}
