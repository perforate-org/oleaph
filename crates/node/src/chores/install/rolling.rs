//! What the meta shard says of the version of an app that is on its way to
//! everybody, as whoever asked is told.

use std::time::{SystemTime, UNIX_EPOCH};

use oleaph_meta::{Rolling, Rollout, SpaceName};
use oleaph_rollout::Pace;
use oleaph_storage::{AppName, Deadline};

use super::Unrecorded;

/// What became of the version of `app` in `space`, `rolling` being what the
/// meta shard says: nothing when there is none that could be moved.
///
/// # Errors
///
/// When it did not do what it was asked, as [`Unrecorded`] says.
pub(crate) fn rolled(
    (space, app): (&SpaceName, &AppName),
    rolling: Option<Rolling>,
) -> Result<String, Unrecorded> {
    let of = || (space.clone(), app.clone());
    let Some(rolling) = rolling else {
        let (space, app) = of();
        return Err(Unrecorded::Still(space, app));
    };
    match rolling {
        Rolling::Underway(_, rollout) => Ok(going(app, &rollout, now())),
        Rolling::Settled(_, version) => {
            Ok(format!("ok: everybody gets version {version} of {app}"))
        }
        Rolling::Overtaken(_) => Err(Unrecorded::Moved(of().1)),
        Rolling::Unkept(_) => Err(Unrecorded::Unkept(of().0)),
        Rolling::Uncontrolled(_) => Err(Unrecorded::Uncontrolled(of().0)),
        Rolling::Unrecorded(_) => Err(Unrecorded::Hurried(of().0)),
        Rolling::Unknown(unknown) => Err(Unrecorded::Unknown(unknown)),
        other => Err(Unrecorded::Unexpected(format!("{other:?}"))),
    }
}

fn now() -> Deadline {
    let since = SystemTime::now().duration_since(UNIX_EPOCH);
    let nanos = u64::try_from(since.unwrap_or_default().as_nanos());
    Deadline::from_nanos(nanos.unwrap_or(u64::MAX))
}

/// How far the version of `app` is that `rollout` tells of, at `now`.
fn going(app: &AppName, rollout: &Rollout, now: Deadline) -> String {
    let underway = rollout.underway();
    let (share, plan) = (underway.step().share(), underway.plan());
    let next = match (underway.pace(), underway.left(now)) {
        (Pace::Held, _) | (Pace::Going, None) => "held".to_owned(),
        (Pace::Going, Some(left)) => format!("the next step in {}s", left.as_secs()),
    };
    let (version, live) = (rollout.version(), rollout.live());
    format!(
        "ok: {share} of the people get version {version} of {app}, the others {live}\n\
         {next}, by {plan}"
    )
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use oleaph_meta::Space;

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
            (Some(Rolling::Unkept(founding)), "default keeps no such"),
            (Some(Rolling::Uncontrolled(founding)), "controller"),
            (Some(Rolling::Unrecorded(founding)), "at once"),
            (Some(Rolling::Unknown(nowhere)), "nowhere"),
        ] {
            let said = rolled(of, rolling).unwrap_err().to_string();
            assert!(said.contains(why), "{said}");
        }
    }

    #[test]
    fn the_clock_is_that_of_the_world() {
        let year = Duration::from_secs(365 * 24 * 60 * 60);
        assert!(now() > Deadline::from_nanos(0).after(year.saturating_mul(50)));
    }
}
