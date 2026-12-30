//! How a node's apps answered requests, as its replicas ran them and as the
//! node served their pages: for the console, and for whoever scrapes it.
//!
//! It is what this node saw since it started. Another tells of what it
//! answered itself.

pub mod logs;
mod paged;
pub mod question;
mod said;

pub use paged::Paged;

use std::fmt::Write as _;
use std::time::{Duration, SystemTime};

use oleaph_consensus::Replicated as _;
use oleaph_http::{Viewed, Views};
use oleaph_meta::SpaceName;
use oleaph_metrics::{Exposition, Histograms, Label, Values};
use oleaph_net::Store;
use oleaph_shard::{Shard, SpaceId};
use oleaph_storage::{AppName, Deadline, Fault, KvStateOn, Page, Told, Toll};

use crate::Net;
use crate::args::looking::Wanted;
use crate::charter::Committees;

const FAILED: Values = Values::counter(
    "oleaph_app_failures_total",
    "Requests that an app's HTTP handler failed to answer, or answered with an error of its own.",
);

const TOOK: Histograms = Histograms::new(
    "oleaph_app_page_seconds",
    "How long an app's HTTP handler took to answer, by the kind of page it says it answered with.",
);

const VIEWED: Values = Values::counter(
    "oleaph_app_views_total",
    "Requests for the pages of an app that one kept may answer, by what did.",
);

/// What an operator asks of an app.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Watch {
    /// What its calls printed and came to, on every node.
    Logs(Wanted),
    /// Which requests it failed to answer, and why.
    Errors,
    /// How long its pages took, and how many were served as kept.
    Pages,
}

/// What an app answered on one of the node's replicas.
struct Seen {
    shard: Shard,
    app: AppName,
    told: Told,
}

impl Seen {
    /// What each app of the shard `shard`, whose keys are `kv`, answered.
    fn of<M>(shard: &Shard, kv: &KvStateOn<M>) -> Vec<Self> {
        kv.apps()
            .map(|(app, _)| Self {
                shard: shard.clone(),
                app: app.clone(),
                told: kv.told(app),
            })
            .collect()
    }
}

/// What the apps answered on the replicas of `store`, and of `committees`.
async fn seen((store, committees): (&Store, &Committees)) -> Vec<Seen> {
    let replicas = store.replicas().into_iter();
    let held = replicas.filter(|replica| replica.is_initialized());
    let mut seen: Vec<Seen> = held
        .flat_map(|replica| replica.read_local(|state| Seen::of(state.shard(), state.kv())))
        .collect();
    for replica in committees.values() {
        let read = replica.read(|state| Seen::of(state.shard(), state.kv()));
        // A replica that stopped tells nothing.
        seen.extend(read.await.unwrap_or_default());
    }
    seen
}

impl Watch {
    /// What the command `word` asks, with `rest` after the app.
    #[must_use]
    pub fn parse(word: &str, rest: &[&str]) -> Option<Self> {
        match (word, rest) {
            ("errors", []) => Some(Self::Errors),
            ("pages", []) => Some(Self::Pages),
            ("logs", options) => Wanted::parse(options).map(Self::Logs),
            _ => None,
        }
    }

    /// What it comes to of the app `app` of the space `name`, by the
    /// replicas of the node and by `views`.
    pub(crate) async fn show(
        self,
        (net, committees): (Net<'_>, &Committees),
        views: &Views,
        (name, app): (&SpaceName, &AppName),
    ) -> String {
        let client = match crate::transacting(net) {
            Ok(client) => client,
            Err(error) => return format!("error: {error}"),
        };
        // Its leaders may still be unknown to it.
        let _learned = client.learn().await;
        let known = match (client.space(name), &self) {
            // One that shares a shard goes by its name in the directory alone.
            (None, Self::Logs(_)) => client.learn_named(name).await,
            (known, _) => known,
        };
        let Some(space) = known else {
            return format!("error: there is no space {name}");
        };
        let (store, quic, _) = net;
        let mut seen = seen((store, committees)).await;
        seen.retain(|seen| seen.shard.space() == space && seen.app == *app);
        match self {
            Self::Logs(wanted) => {
                let named = (space, name.clone());
                logs::look(quic.clone(), &client, (named, app), &wanted).await
            }
            Self::Errors => failures(app, &seen, Deadline::of(SystemTime::now())),
            Self::Pages => pages(app, &seen, views.of(space, app)),
        }
    }
}

/// The failures of `app` that were `seen`, as of `now`: a line for each kind,
/// then why, set in.
fn failures(app: &AppName, seen: &[Seen], now: Deadline) -> String {
    let mut out = String::new();
    for on in seen {
        for fault in on.told.faults() {
            let _line = writeln!(out, "{} {}", on.shard.id(), failure(fault, now));
            for line in fault.why().lines() {
                let _why = writeln!(out, "    {line}");
            }
        }
    }
    if out.is_empty() {
        return format!("ok: {app} failed to answer no request here since the node started");
    }
    out.trim_end().to_owned()
}

/// What tells of `fault` but why, as of `now`.
fn failure(fault: &Fault, now: Deadline) -> String {
    let last = format!(
        "{}, last {} ago, request {}",
        fault.path(),
        ago(fault.last(), now),
        fault.request()
    );
    let failed = match fault.toll() {
        Toll::Somebody => "failed",
        Toll::Nobody => "failed in the shadow",
    };
    match fault.count() {
        1 => format!("version {} {failed} once: {last}", fault.version()),
        count => format!(
            "version {} {failed} {count} times since {} ago: {last}",
            fault.version(),
            ago(fault.first(), now)
        ),
    }
}

/// How long before `now` `then` was, in the largest unit it fills.
fn ago(then: Deadline, now: Deadline) -> String {
    rounded(Duration::from_millis(
        now.millis().saturating_sub(then.millis()),
    ))
}

/// `long`, in the largest unit it fills.
pub(crate) fn rounded(long: Duration) -> String {
    let passed = long.as_millis();
    let units = [(86_400_000, "d"), (3_600_000, "h"), (60_000, "min")];
    let filled = units.into_iter().find(|(unit, _)| passed >= *unit);
    let (unit, name) = filled.unwrap_or((1000, "s"));
    format!("{} {name}", passed.checked_div(unit).unwrap_or_default())
}

/// How long the pages of `app` that were `seen` took, a line for each kind,
/// and how those `viewed` were answered.
fn pages(app: &AppName, seen: &[Seen], viewed: Viewed) -> String {
    let mut lines = vec![answers(app, viewed)];
    for on in seen {
        let shard = on.shard.id();
        let pages = on.told.pages().iter();
        lines.extend(pages.map(|page| format!("{shard} {}", times(page))));
    }
    lines.join("\n")
}

/// How the requests `viewed` for the pages of `app` were answered.
fn answers(app: &AppName, viewed: Viewed) -> String {
    let (kept, stale, drawn) = (viewed.kept(), viewed.stale(), viewed.drawn());
    let spared = kept.saturating_add(stale);
    let all = spared.saturating_add(drawn);
    spared.saturating_mul(100).checked_div(all).map_or_else(
        || format!("ok: this node answered no request for a page of {app} since it started"),
        |percent| {
            format!(
                "ok: of {all} requests for pages of {app}, {percent}% were answered with one kept: \
                 {kept} as new, {stale} out of date, {drawn} drawn"
            )
        },
    )
}

/// How long the pages of the kind `page` took.
fn times(page: &Page) -> String {
    let times = page.times();
    let within = |percent| {
        times
            .within(percent)
            .map_or_else(|| "more than 10 s".to_owned(), |took| format!("{took:?}"))
    };
    let mean = times.sum_micros().checked_div(times.count());
    let mean = Duration::from_micros(mean.unwrap_or_default());
    let drawn = match times.count() {
        1 => "once".to_owned(),
        count => format!("{count} times"),
    };
    format!(
        "{} drawn {}: {mean:?} each, half within {}, 95% within {}",
        page.route(),
        drawn,
        within(50),
        within(95)
    )
}

/// How the apps answered on the replicas of `held`, and the node with their
/// pages, as `views` counts, as a page of metrics.
pub async fn metrics(held: (&Store, &Committees), views: &Views) -> String {
    exposed(&seen(held).await, &views.all())
}

/// The page that says what was `seen` and `viewed`.
fn exposed(seen: &[Seen], viewed: &[(SpaceId, AppName, Viewed)]) -> String {
    let mut out = Exposition::default();
    for on in seen {
        let of = [
            Label::new("shard", &on.shard.id().get()),
            Label::new("app", &on.app),
        ];
        out.value(&FAILED, &of, on.told.failed());
        for page in on.told.pages() {
            let [shard, app] = of.clone();
            let kind = [shard, app, Label::new("route", &page.route())];
            out.histogram(&TOOK, &kind, page.times());
        }
    }
    for (space, app, counts) in viewed {
        for (answer, count) in [
            ("kept", counts.kept()),
            ("stale", counts.stale()),
            ("drawn", counts.drawn()),
        ] {
            let labels = [
                Label::new("space", &space.get()),
                Label::new("app", app),
                Label::new("answer", &answer),
            ];
            out.value(&VIEWED, &labels, count);
        }
    }
    out.into_text()
}

#[cfg(test)]
mod tests {
    use super::{Deadline, Wanted, Watch, ago};

    #[test]
    fn a_word_tells_what_is_asked_of_an_app() {
        assert_eq!(Watch::parse("errors", &[]), Some(Watch::Errors));
        assert_eq!(Watch::parse("pages", &[]), Some(Watch::Pages));
        let three = ["--last", "3"];
        let wanted = Wanted::parse(&three).unwrap();
        assert_eq!(Watch::parse("logs", &three), Some(Watch::Logs(wanted)));
        let refused: [(&str, &[&str]); 4] = [
            ("errors", &["now"]),
            ("pages", &["now"]),
            ("logs", &["now"]),
            ("lines", &[]),
        ];
        for (word, rest) in refused {
            assert_eq!(Watch::parse(word, rest), None, "{word}");
        }
    }

    #[test]
    fn how_long_ago_is_told_in_the_largest_unit_it_fills() {
        let now = Deadline::from_millis(200_000_000);
        let before = |millis: u64| ago(Deadline::from_millis(200_000_000 - millis), now);
        for (millis, told) in [
            (999, "0 s"),
            (59_999, "59 s"),
            (60_000, "1 min"),
            (3_599_999, "59 min"),
            (3_600_000, "1 h"),
            (86_399_999, "23 h"),
            (172_800_000, "2 d"),
        ] {
            assert_eq!(before(millis), told, "{millis}");
        }
        let later = Deadline::from_millis(200_000_001);
        assert_eq!(ago(later, now), "0 s", "by another clock");
    }
}
