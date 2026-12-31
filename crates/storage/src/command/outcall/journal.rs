//! How a shard's apps answered HTTP requests, as this process saw it: which
//! failed and why, and how long each kind of page took.
//!
//! It is no part of the shard's state. Each replica keeps what it ran
//! itself, in memory, until the process ends, and none reaches the log. An
//! app that fails says why on its standard error, which whoever asked for
//! the page is not told: only who may ask the shard for its journal is.
//!
//! Failures are kept by kind, so one that happens on every request takes
//! no more room than one that happened once, and pushes no rarer one out.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use oleaph_cohort::{Failed, Failing, Person, Share};
use oleaph_logs::{Level, Lines, RequestId, plain};
use oleaph_metrics::Histogram;
use parking_lot::Mutex;

use self::others::{Answered, Lately};
use super::{Header, Response};
use crate::across::Deadline;
use crate::command::app::Resident;
use crate::command::body::Digest;
use crate::command::install::{Candidate, Edition};

mod others;

pub use others::Others;

/// The header by which an app's HTTP handler names the kind of page it
/// answers with, as `/items/[id]`: the shard's journal counts pages by it,
/// and takes it off the response.
pub const ROUTE: &str = "oleaph-route";

/// Of how many apps of areas a shard's journal tells.
const MOST_HOUSED: usize = 256;
/// How many kinds of failure an app's journal keeps.
const MOST_FAULTS: usize = 64;
/// How many kinds of page an app's journal keeps, besides
/// [`Page::others`].
const MOST_ROUTES: usize = 128;
/// The longest name of a kind of page kept, in bytes.
const MOST_ROUTE: usize = 256;
/// The longest path kept with a failure, in bytes.
const MOST_PATH: usize = 1024;
/// The most of the end of what an app printed kept with a failure, in bytes.
const MOST_PRINTED: usize = 4 << 10;
/// Under what the kinds of page past [`MOST_ROUTES`] are counted, and those
/// that name none.
const OTHERS: &str = "other";

/// What a shard's apps answered here, by app. Its copies share it.
///
/// Of the apps of areas, it keeps [`MOST_HOUSED`] alone, those that answered
/// last, as anybody may have one.
#[derive(Debug, Clone, Default)]
pub(crate) struct Journal(Arc<Mutex<BTreeMap<Resident, Diary>>>);

/// The journal is no part of the state it lies in.
impl PartialEq for Journal {
    fn eq(&self, _other: &Self) -> bool {
        true
    }
}

impl Eq for Journal {}

impl Journal {
    /// Where what `app` answers is noted.
    pub(crate) fn of(&self, app: Resident) -> Noting {
        Noting {
            journal: self.clone(),
            app,
            whose: Whose::Everybody,
        }
    }

    /// What `app` answered so far.
    pub(crate) fn told(&self, app: &Resident) -> Told {
        let diaries = self.0.lock();
        diaries.get(app).map_or_else(Told::default, Diary::told)
    }

    /// Forgets what `app`, which is gone, answered.
    pub(crate) fn forget(&self, app: &Resident) {
        let _gone = self.0.lock().remove(app);
    }
}

/// Has `diaries` have room for one of `app`: of those of areas, the one that
/// answered longest ago goes.
fn make_room(diaries: &mut BTreeMap<Resident, Diary>, app: &Resident) {
    if !app.is_housed() || diaries.contains_key(app) {
        return;
    }
    let housed = || diaries.iter().filter(|(of, _)| of.is_housed());
    if housed().count() < MOST_HOUSED {
        return;
    }
    let oldest = housed().min_by_key(|(_, diary)| diary.last);
    if let Some(oldest) = oldest.map(|(of, _)| of.clone()) {
        let _gone = diaries.remove(&oldest);
    }
}

/// Where what an app answers is noted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Noting {
    journal: Journal,
    app: Resident,
    whose: Whose,
}

/// Whom the version answers that a request is given to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Whose {
    /// Whoever tries it, beside the one that the app runs.
    Trial,
    /// Everybody, as there is one version.
    Everybody,
    /// This person, who gets the candidate or the version that it is to
    /// replace.
    Either(Candidate, Person),
    /// Nobody: the candidate is tried on a request of this person, which the
    /// version that it is to replace answered.
    Nobody(Candidate, Person),
}

/// A request that an app's HTTP handler was given.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Asked<'call> {
    target: &'call str,
    version: Digest,
    at: Deadline,
    request: RequestId,
}

impl<'call> Asked<'call> {
    /// A request for the path and query `target`, given to the version
    /// `version` of the app at `at`, of the number `request`.
    pub(crate) const fn new(
        target: &'call str,
        version: Digest,
        (at, request): (Deadline, RequestId),
    ) -> Self {
        Self {
            target,
            version,
            at,
            request,
        }
    }
}

impl Noting {
    /// The same, for a request of `person` for the version `named`, if it
    /// names one. Else `person` gets `candidate`, if there is one, or the
    /// version that it is to replace: whom either fails is counted, to
    /// compare the two.
    pub(crate) fn serving(
        self,
        (named, person): (Option<Edition>, Person),
        candidate: Option<Candidate>,
    ) -> Self {
        let whose = match (named, candidate) {
            (Some(_), _) => Whose::Trial,
            (None, Some(candidate)) => Whose::Either(candidate, person),
            (None, None) => self.whose,
        };
        Self { whose, ..self }
    }

    /// The same, where `candidate` is tried in the shadow on a request of
    /// `person`: only a failure is noted.
    pub(crate) fn shadowing(self, candidate: Candidate, person: Person) -> Self {
        Self {
            whose: Whose::Nobody(candidate, person),
            ..self
        }
    }

    /// The version that nobody gets yet, if what is noted is to be compared
    /// with it.
    pub(crate) fn untried(&self) -> Option<Candidate> {
        let nobody = |its: &Candidate| its.cohort().share() == Share::NOBODY;
        match self.whose {
            Whose::Either(candidate, _) => Some(candidate).filter(nobody),
            Whose::Trial | Whose::Everybody | Whose::Nobody(..) => None,
        }
    }

    /// Notes that the app answered `asked` within `took` with `visited`, the
    /// response or why there is none, having printed `printed`. Takes off
    /// the response what is for the journal alone.
    pub(crate) fn note(
        &self,
        asked: Asked<'_>,
        took: Duration,
        (visited, printed): (&mut Result<Response, Vec<u8>>, &Lines),
    ) {
        let route = visited.as_mut().ok().and_then(routed);
        let failed = match visited {
            Ok(response) => (!response.is_answer()).then(String::new),
            Err(reason) => Some(String::from_utf8_lossy(reason).into_owned()),
        };
        let why = failed.map(|reason| joined(&printed.end(Level::Error, MOST_PRINTED), &reason));
        let mut diaries = self.journal.0.lock();
        make_room(&mut diaries, &self.app);
        diaries.entry(self.app.clone()).or_default().note(
            asked,
            (route.as_deref(), took),
            (why, self.whose),
        );
    }
}

/// The kind of page `response` says it is, which it says no more.
fn routed(response: &mut Response) -> Option<String> {
    let headers = response.headers_mut();
    let is_route = |(name, _): &Header| name.eq_ignore_ascii_case(ROUTE);
    let at = headers.iter().position(is_route)?;
    let (_, value) = headers.swap_remove(at);
    headers.retain(|header| !is_route(header));
    String::from_utf8(value).ok().map(|route| plain(&route))
}

/// What the app printed, then why the call failed, as one text, which moves
/// no cursor of the terminal it is shown on.
fn joined(printed: &str, reason: &str) -> String {
    match (printed.trim(), reason) {
        ("", "") => "the app answered with an error, and printed nothing".to_owned(),
        ("", why) | (why, "") => plain(why),
        (printed, reason) => plain(&format!("{printed}\n{reason}")),
    }
}

/// What one app answered.
#[derive(Debug, Default)]
struct Diary {
    /// When it answered last, once it did.
    last: Option<Deadline>,
    /// How many failed, those of kinds forgotten too.
    failed: u64,
    faults: BTreeMap<Kind, Fault>,
    pages: BTreeMap<String, Arc<Histogram>>,
    failing: Option<Failing>,
    lately: Lately,
}

impl Diary {
    /// Counts the answer to `asked`, a page of `route` that took `took`, or
    /// the failure if there is a reason for one, and whose it is.
    fn note(
        &mut self,
        asked: Asked<'_>,
        (route, took): (Option<&str>, Duration),
        (failure, whose): (Option<String>, Whose),
    ) {
        self.last = self.last.max(Some(asked.at));
        if let Whose::Nobody(candidate, person) = whose {
            if let Some(why) = failure {
                self.count(candidate, Failed::InShadow(person));
                self.fail(asked, (Toll::Nobody, why));
            }
            return;
        }
        self.page(route).record(took);
        let answered = match failure {
            None => Answered::Well,
            Some(_) => Answered::Badly,
        };
        match whose {
            Whose::Trial | Whose::Nobody(..) => {}
            Whose::Everybody => self.lately.count(asked.at, None, answered),
            Whose::Either(candidate, person) => {
                if asked.version != candidate.digest() {
                    self.lately
                        .count(asked.at, Some(candidate.cohort()), answered);
                }
                if answered == Answered::Badly {
                    self.count(candidate, Failed::Truly(person));
                }
            }
        }
        if let Some(why) = failure {
            self.failed = self.failed.saturating_add(1);
            self.fail(asked, (Toll::Somebody, why));
        }
    }

    /// Counts whom a version `failed` while `candidate` was on its way.
    fn count(&mut self, candidate: Candidate, failed: Failed) {
        let cohort = candidate.cohort();
        self.failing
            .get_or_insert_with(|| Failing::new(cohort.turn()))
            .count(cohort, failed);
    }

    /// Where the times of the pages of `route` are counted.
    fn page(&mut self, route: Option<&str>) -> &Histogram {
        let named = route.filter(|route| {
            route.len() <= MOST_ROUTE
                && (self.pages.contains_key(*route) || self.pages.len() < MOST_ROUTES)
        });
        self.pages
            .entry(named.unwrap_or(OTHERS).to_owned())
            .or_default()
    }

    /// Keeps a failure to answer `asked` with its `toll`, for which `why` is
    /// the reason.
    fn fail(&mut self, asked: Asked<'_>, (toll, why): (Toll, String)) {
        let version = Edition::of(asked.version);
        let kind = Kind::of((version, toll), &why);
        if !self.faults.contains_key(&kind) && self.faults.len() >= MOST_FAULTS {
            let faults = self.faults.iter();
            let oldest = faults.min_by_key(|(_, fault)| fault.last);
            if let Some(oldest) = oldest.map(|(of, _)| of.clone()) {
                let _forgotten = self.faults.remove(&oldest);
            }
        }
        let fault = self.faults.entry(kind).or_insert_with(|| Fault {
            version,
            toll,
            count: 0,
            first: asked.at,
            last: asked.at,
            request: asked.request,
            path: String::new(),
            why: String::new(),
        });
        fault.happened(asked, why);
    }

    fn told(&self) -> Told {
        let mut faults: Vec<Fault> = self.faults.values().cloned().collect();
        faults.sort_by_key(|fault| std::cmp::Reverse(fault.last));
        let pages = self.pages.iter().map(|(route, times)| Page {
            route: route.clone(),
            times: Arc::clone(times),
        });
        Told {
            failed: self.failed,
            faults,
            pages: pages.collect(),
            failing: self.failing.clone(),
            others: self
                .failing
                .as_ref()
                .map(|failing| self.lately.others(failing)),
        }
    }
}

/// `text` as far as `most` bytes, at the end of a character.
fn cut(text: &str, most: usize) -> &str {
    let mut ends = (0..=most.min(text.len())).rev();
    ends.find_map(|end| text.get(..end)).unwrap_or_default()
}

/// Whom a failure of an app failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[expect(
    clippy::exhaustive_enums,
    reason = "it failed somebody or not, and whoever tells of it says which"
)]
pub enum Toll {
    /// Whoever asked.
    Somebody,
    /// Nobody: another version had answered, and this one was tried on the
    /// request in the shadow after that.
    Nobody,
}

/// What tells one kind of failure from another: the version of the app that
/// failed, its toll, what the reason begins with, and the place it names first. Digits
/// count for nothing, as a number of an order or the time of day would make
/// every failure one of its own.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Kind {
    version: String,
    toll: Toll,
    says: String,
    place: String,
}

impl Kind {
    fn of((version, toll): (Edition, Toll), why: &str) -> Self {
        let mut lines = why.lines().map(str::trim).filter(|line| !line.is_empty());
        let says = lines.next().unwrap_or_default();
        // The engines of JavaScript write a place as `at name (file:1:2)`,
        // or as `name@file:1:2`.
        let place = lines.find(|line| line.starts_with("at ") || line.contains('@'));
        Self {
            version: version.to_string(),
            toll,
            says: unnumbered(says),
            place: place.unwrap_or_default().to_owned(),
        }
    }
}

/// `line`, with `#` for each run of digits.
fn unnumbered(line: &str) -> String {
    let mut says = String::new();
    for character in line.chars() {
        if !character.is_ascii_digit() {
            says.push(character);
        } else if !says.ends_with('#') {
            says.push('#');
        }
    }
    says
}

/// What an app answered on a replica since its process began.
#[derive(Debug, Clone, Default)]
pub struct Told {
    failed: u64,
    faults: Vec<Fault>,
    pages: Vec<Page>,
    failing: Option<Failing>,
    others: Option<Others>,
}

impl Told {
    /// How many requests it failed to answer, but for those of
    /// [`Toll::Nobody`], and of kinds no longer told too.
    #[must_use]
    pub const fn failed(&self) -> u64 {
        self.failed
    }

    /// The kinds of failure, the one that happened last first.
    #[must_use]
    pub fn faults(&self) -> &[Fault] {
        &self.faults
    }

    /// The kinds of page, by name.
    #[must_use]
    pub fn pages(&self) -> &[Page] {
        &self.pages
    }

    /// Whom it failed in the last rollout that failed anyone here.
    #[must_use]
    pub const fn failing(&self) -> Option<&Failing> {
        self.failing.as_ref()
    }

    /// How those fared lately who did not get the new version in that rollout.
    #[must_use]
    pub fn others(&self) -> Others {
        self.others.unwrap_or_default()
    }

    /// Whom it failed in the rollout of `turn`, and how those fared who did not
    /// get the new version then: `None` while that failed nobody here, when the
    /// other two tell of the one before.
    #[must_use]
    pub fn of_turn(&self, turn: u64) -> Option<(&Failing, Others)> {
        let failing = self.failing().filter(|failing| failing.turn() == turn)?;
        Some((failing, self.others()))
    }
}

/// A kind of failure of an app to answer a request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fault {
    version: Edition,
    toll: Toll,
    count: u64,
    first: Deadline,
    last: Deadline,
    request: RequestId,
    path: String,
    why: String,
}

impl Fault {
    /// Counts that it happened once more, on `asked`, for the reason `why`.
    fn happened(&mut self, asked: Asked<'_>, why: String) {
        self.count = self.count.saturating_add(1);
        self.last = self.last.max(asked.at);
        self.request = asked.request;
        cut(asked.target, MOST_PATH).clone_into(&mut self.path);
        self.why = why;
    }

    /// The version of the app that failed.
    #[must_use]
    pub const fn version(&self) -> Edition {
        self.version
    }

    /// Whom it failed.
    #[must_use]
    pub const fn toll(&self) -> Toll {
        self.toll
    }

    /// How often it happened.
    #[must_use]
    pub const fn count(&self) -> u64 {
        self.count
    }

    /// When it happened first.
    #[must_use]
    pub const fn first(&self) -> Deadline {
        self.first
    }

    /// When it happened last.
    #[must_use]
    pub const fn last(&self) -> Deadline {
        self.last
    }

    /// The number of the request that failed the last time, by which what the
    /// app logged of it is found.
    #[must_use]
    pub const fn request(&self) -> RequestId {
        self.request
    }

    /// The path and query that were asked for the last time.
    #[must_use]
    pub fn path(&self) -> &str {
        &self.path
    }

    /// What the app printed the last time, and why its call failed.
    #[must_use]
    pub fn why(&self) -> &str {
        &self.why
    }
}

/// A kind of page an app answers with, and how long it took to.
#[derive(Debug, Clone)]
pub struct Page {
    route: String,
    times: Arc<Histogram>,
}

impl Page {
    /// Its name, as the app's handler gives it by [`ROUTE`], or `other`.
    #[must_use]
    pub fn route(&self) -> &str {
        &self.route
    }

    /// How long each took.
    #[must_use]
    pub fn times(&self) -> &Histogram {
        &self.times
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use oleaph_cohort::{Cohort, Person, Share};
    use oleaph_logs::{Moment, RequestId};

    use super::{
        Asked, Candidate, Digest, Journal, Lines, MOST_FAULTS, MOST_HOUSED, MOST_ROUTES, ROUTE,
        Resident, Response, Told, Toll,
    };
    use crate::across::Deadline;

    /// The app that answers.
    fn shop() -> Resident {
        Resident::new(None, &"shop".parse().unwrap())
    }

    /// The lines of `text`.
    fn lines(text: &str) -> Lines {
        let mut lines = Lines::NONE;
        for line in text.split('\n') {
            lines.push(super::Level::Error, line);
        }
        lines
    }

    /// Notes that the version `version` of the shop answered `target` at
    /// `at` seconds with `visited`, having printed `printed`.
    fn note(
        journal: &Journal,
        (version, target, at): (&[u8], &str, u64),
        mut visited: Result<Response, Vec<u8>>,
        printed: &str,
    ) -> Result<Response, Vec<u8>> {
        let at = Deadline::from_millis(at.saturating_mul(1000));
        let number = RequestId::issued(Moment::from_millis(at.millis()), [0; 10]);
        let asked = Asked::new(target, Digest::component(version), (at, number));
        let took = Duration::from_millis(3);
        journal
            .of(shop())
            .note(asked, took, (&mut visited, &lines(printed)));
        visited
    }

    fn answered(status: u16, route: Option<&str>) -> Response {
        let mut headers = vec![("x-a".into(), b"1".to_vec())];
        headers.extend(route.map(|route| ("Oleaph-Route".into(), route.as_bytes().to_vec())));
        Response::new(status, headers, Vec::new())
    }

    /// What each kind of failure told is: how often, where and why.
    fn faults(told: &Told) -> Vec<(u64, &str, &str)> {
        let faults = told.faults().iter();
        faults
            .map(|fault| (fault.count(), fault.path(), fault.why()))
            .collect()
    }

    #[test]
    fn failures_are_kept_by_kind_with_the_last_of_each() {
        let journal = Journal::default();
        let boom =
            |id: u32, line: u32| format!("Error: no item {id}\n    at item (app.js:{line}:1)\n");
        let failed = |at, target, printed: &str| {
            let _response = note(
                &journal,
                (b"a", target, at),
                Ok(answered(500, None)),
                printed,
            );
        };
        failed(1, "/items/1", &boom(1, 7));
        failed(3, "/items/22", &boom(22, 7));
        failed(2, "/items/3", &boom(3, 9));
        let trapped = Err(b"ERR out of fuel".to_vec());
        let _ran = note(&journal, (b"a", "/slow", 4), trapped, "");
        let _fine = note(
            &journal,
            (b"a", "/", 5),
            Ok(answered(404, None)),
            "a warning",
        );
        let told = journal.told(&shop());
        let [last, other] = [boom(22, 7), boom(3, 9)];
        let expected = [
            (1, "/slow", "ERR out of fuel"),
            (2, "/items/22", last.trim_end()),
            (1, "/items/3", other.trim_end()),
        ];
        assert_eq!(faults(&told), expected);
        let twice = told.faults().get(1).unwrap();
        assert_eq!(twice.first(), Deadline::from_millis(1000));
        assert_eq!(twice.last(), Deadline::from_millis(3000));
        let number = twice.request().at();
        assert_eq!(number, Some(Moment::from_millis(3000)), "the last's");
        assert_eq!(twice.version(), crate::Edition::of(Digest::component(b"a")));
    }

    #[test]
    fn what_fails_in_the_shadow_fails_nobody() {
        let journal = Journal::default();
        let two = Candidate::new(Digest::component(b"two"), Cohort::new(3, Share::NOBODY));
        let run = |person: &[u8], status| {
            let asked = Asked::new(
                "/",
                Digest::component(b"two"),
                (Deadline::from_millis(1), RequestId::hashed([1; 16])),
            );
            let noting = journal.of(shop());
            let noting = noting.shadowing(two, Person::named(person));
            let mut visited = Ok(answered(status, None));
            noting.note(
                asked,
                Duration::from_millis(3),
                (&mut visited, &lines("boom")),
            );
        };
        run(b"a", 200);
        let told = journal.told(&shop());
        assert!(told.failing().is_none() && told.faults().is_empty());
        run(b"a", 500);
        run(b"b", 503);
        let _truly = note(&journal, (b"two", "/", 1), Ok(answered(500, None)), "boom");
        let shadowed = journal.told(&shop());
        assert_eq!(shadowed.failed(), 1, "that of somebody");
        assert_eq!(shadowed.pages().len(), 1);
        assert_eq!(shadowed.pages().first().unwrap().times().count(), 1);
        let mut kinds: Vec<_> = shadowed
            .faults()
            .iter()
            .map(|f| (f.count(), f.toll()))
            .collect();
        kinds.sort_unstable();
        assert_eq!(kinds, [(1, Toll::Somebody), (2, Toll::Nobody)]);
        let counts = shadowed.failing().unwrap().counts();
        assert_eq!(
            counts.into_iter().collect::<Vec<_>>(),
            [(Share::NOBODY, (2, 0))]
        );
    }

    #[test]
    fn a_run_of_digits_is_told_as_one() {
        assert_eq!(super::unnumbered("no item 42 of 7a1"), "no item # of #a#");
    }

    #[test]
    fn a_failure_of_another_version_is_of_another_kind() {
        let journal = Journal::default();
        for version in [b"a", b"b"] {
            let _response = note(&journal, (version, "/", 1), Ok(answered(500, None)), "boom");
        }
        assert_eq!(journal.told(&shop()).faults().len(), 2);
    }

    #[test]
    fn a_long_path_is_cut_between_characters() {
        let journal = Journal::default();
        let path = format!("/{}", "é".repeat(600));
        let _response = note(&journal, (b"a", &path, 1), Ok(answered(500, None)), "");
        let told = journal.told(&shop());
        let kept = told.faults().first().unwrap().path().to_owned();
        assert_eq!(kept.len(), 1023, "half a character is left out");
        assert!(path.starts_with(&kept));
    }

    #[test]
    fn a_reason_says_what_was_printed_and_why_the_call_failed() {
        let journal = Journal::default();
        let trapped = Err(b"ERR trapped".to_vec());
        let _both = note(&journal, (b"a", "/", 2), trapped, "\nlast words\n");
        let _none = note(&journal, (b"a", "/", 1), Ok(answered(503, None)), "");
        assert_eq!(
            faults(&journal.told(&shop())),
            [
                (1, "/", "last words\nERR trapped"),
                (
                    1,
                    "/",
                    "the app answered with an error, and printed nothing"
                ),
            ]
        );
    }

    #[test]
    fn a_reason_moves_no_cursor() {
        let journal = Journal::default();
        let printed = "\u{1b}[2Jboom\r\n\tat é";
        let _response = note(&journal, (b"a", "/", 1), Ok(answered(500, None)), printed);
        let shown = "\u{fffd}[2Jboom\u{fffd}\n at é";
        assert_eq!(faults(&journal.told(&shop())), [(1, "/", shown)]);
    }

    #[test]
    fn the_kind_that_happened_longest_ago_makes_room() {
        let journal = Journal::default();
        let letters = |of: usize| "x".repeat(of);
        for of in 0..=MOST_FAULTS {
            let at = u64::try_from(of).unwrap();
            let printed = letters(of + 1);
            let _response = note(&journal, (b"a", "/", at), Ok(answered(500, None)), &printed);
        }
        let told = journal.told(&shop());
        assert_eq!(told.faults().len(), MOST_FAULTS);
        let all = u64::try_from(MOST_FAULTS + 1).unwrap();
        assert_eq!(told.failed(), all, "counts those forgotten too");
        let kept = |of: usize| told.faults().iter().any(|fault| fault.why() == letters(of));
        assert!(!kept(1), "the first");
        assert!(kept(2) && kept(MOST_FAULTS + 1), "the others");
    }

    #[test]
    fn pages_are_timed_by_the_route_that_the_response_says_no_more() {
        let journal = Journal::default();
        let answer =
            |route: Option<&str>| note(&journal, (b"a", "/x", 1), Ok(answered(200, route)), "");
        for _ in 0..2 {
            let (_, headers, _) = answer(Some("/items/[id]")).unwrap().into_parts();
            assert_eq!(headers, [("x-a".into(), b"1".to_vec())], "without {ROUTE}");
        }
        let _unnamed = answer(None);
        let _long = answer(Some(&"r".repeat(257)));
        for of in 0..MOST_ROUTES {
            let _more = answer(Some(&format!("/{of}")));
        }
        let told = journal.told(&shop());
        let count = |route: &str| {
            let page = told.pages().iter().find(|page| page.route() == route);
            page.map(|page| page.times().count())
        };
        assert_eq!(count("/items/[id]"), Some(2));
        assert_eq!(count("/0"), Some(1));
        // Two that named none, or too long a one, and two past the most.
        assert_eq!(count("other"), Some(4));
        assert_eq!(told.pages().len(), MOST_ROUTES);
        assert!(told.faults().is_empty());
    }

    #[test]
    fn an_app_that_is_gone_is_forgotten() {
        let journal = Journal::default();
        let _response = note(&journal, (b"a", "/", 1), Ok(answered(500, None)), "");
        journal.forget(&Resident::new(None, &"blog".parse().unwrap()));
        assert_eq!(journal.told(&shop()).faults().len(), 1);
        journal.forget(&shop());
        assert!(journal.told(&shop()).faults().is_empty());
        assert!(journal.told(&shop()).pages().is_empty());
    }

    #[test]
    fn a_journal_is_no_part_of_the_state() {
        let journal = Journal::default();
        let _response = note(&journal, (b"a", "/", 1), Ok(answered(500, None)), "");
        assert_eq!(journal, Journal::default());
        let copy = journal.clone();
        let _again = note(&copy, (b"a", "/", 1), Ok(answered(500, None)), "");
        let told = journal.told(&shop());
        assert_eq!(
            faults(&told).first().map(|fault| fault.0),
            Some(2),
            "shared"
        );
    }

    #[test]
    fn of_the_apps_of_areas_those_that_answered_last_are_told_of() {
        let journal = Journal::default();
        let of = |area: usize| {
            let area = crate::Prefix::new(area.to_be_bytes());
            Resident::new(Some(&area), &"shop".parse().unwrap())
        };
        let fail = |app: &Resident, at| {
            let at = Deadline::from_millis(at);
            let number = RequestId::issued(Moment::from_millis(0), [0; 10]);
            let asked = Asked::new("/", Digest::component(b"a"), (at, number));
            let mut visited = Err(Vec::new());
            let noting = journal.of(app.clone());
            noting.note(asked, Duration::ZERO, (&mut visited, &Lines::NONE));
        };
        fail(&shop(), 0);
        for area in 0..MOST_HOUSED {
            fail(&of(area), 1);
        }
        fail(&of(0), 2);
        fail(&of(MOST_HOUSED), 2);
        let failed = |app: &Resident| journal.told(app).failed();
        assert_eq!([0, 1, MOST_HOUSED].map(|area| failed(&of(area))), [2, 0, 1]);
        assert_eq!(failed(&shop()), 1, "the shard's own stay");
    }
}
