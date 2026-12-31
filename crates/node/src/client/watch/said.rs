//! What the nodes told of the logs of a space, put together and written for
//! whoever looks after it.

use std::collections::{BTreeMap, BTreeSet};

use oleaph_consensus::NodeId;
use oleaph_logs::{Entry, Moment};
use oleaph_storage::Deadline;

use super::asking::{Silence, Untold};
use super::question::Logged;
use crate::args::archival::moment::Moment as Written;
use crate::args::looking::Source;

/// What tells one call from the others: runs of it on several nodes, as each
/// member of a committee makes, have all of it in common.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Run {
    at: Moment,
    source: Source,
    /// Which call it was, what it came to, and what it printed.
    said: String,
    /// How many runs like it came before it on the same node.
    before: usize,
}

/// Where a call ran.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Shown {
    /// It, as the first node that told of it ran it.
    entry: Entry,
    nodes: BTreeSet<NodeId>,
}

/// What the nodes told, put together.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Gathered {
    runs: BTreeMap<Run, Shown>,
    /// What has logs, whether or not they were asked for.
    sources: BTreeSet<Source>,
    /// How many calls each node that kept not all of them passed over.
    dropped: BTreeMap<NodeId, u64>,
    silence: Silence,
    /// Why there may be more that nobody was asked for.
    lack: Option<String>,
}

impl Gathered {
    /// Notes `why` there may be more that nobody was asked for, if there may.
    pub(super) fn lack(&mut self, why: Option<String>) {
        self.lack = why;
    }

    /// Takes in what `node` told, or why it told nothing.
    pub(super) fn take(&mut self, node: NodeId, told: Result<Logged, Untold>) {
        match told {
            Ok(sources) => {
                for (source, found) in sources {
                    self.pass(node, found.dropped());
                    self.keep(node, &source, found.into_entries());
                    let _new = self.sources.insert(source);
                }
            }
            Err(untold) => self.silence.add(node, untold),
        }
    }

    /// Notes that `node` kept nothing of `count` calls.
    fn pass(&mut self, node: NodeId, count: u64) {
        if count > 0 {
            let dropped = self.dropped.entry(node).or_default();
            *dropped = dropped.saturating_add(count);
        }
    }

    /// Takes in the calls of `source` that `node` tells of.
    fn keep(&mut self, node: NodeId, source: &Source, entries: Vec<Entry>) {
        for entry in entries {
            let mut run = Run::of(source, &entry);
            // A node that ran two calls alike tells of both.
            run.before = self.alike(&run, node);
            let shown = self.runs.entry(run).or_insert_with(|| Shown {
                entry,
                nodes: BTreeSet::new(),
            });
            let _new = shown.nodes.insert(node);
        }
    }

    /// How many runs like `run`, which is the first of them, `node` told of.
    fn alike(&self, run: &Run, node: NodeId) -> usize {
        let alike = self.runs.range(run..).take_while(|(other, _)| {
            (other.at, &other.source, &other.said) == (run.at, &run.source, &run.said)
        });
        alike
            .filter(|(_, shown)| shown.nodes.contains(&node))
            .count()
    }

    /// Keeps the last `most` calls.
    pub(super) fn keep_last(&mut self, most: usize) {
        for _ in most..self.runs.len() {
            let _first = self.runs.pop_first();
        }
    }

    /// Forgets the calls that began before `at`.
    pub(super) fn drop_before(&mut self, at: Moment) {
        self.runs.retain(|run, _| run.at >= at);
    }

    /// Forgets the calls that `seen` has.
    pub(super) fn drop_seen(&mut self, seen: &Self) {
        self.runs.retain(|run, _| !seen.runs.contains_key(run));
    }

    /// Takes in the calls of `more`.
    pub(super) fn add(&mut self, more: &Self) {
        let runs = more.runs.iter();
        self.runs
            .extend(runs.map(|(run, shown)| (run.clone(), shown.clone())));
    }

    /// Since when a call that was not among these, the last `most` as of
    /// `began`, is new: one from before them was left out, not missed.
    #[must_use]
    pub(super) fn new_from(&self, most: usize, began: Moment) -> Moment {
        if self.runs.len() < most {
            return Moment::from_millis(0);
        }
        self.runs.keys().next().map_or(began, |first| first.at)
    }

    /// Whether no node showed anything, as whoever asked controls no such
    /// space.
    #[must_use]
    pub(super) fn is_barred(&self) -> bool {
        self.runs.is_empty() && self.silence.is_barred()
    }

    /// The calls, from the first to the last, as text.
    #[must_use]
    pub(super) fn calls(&self) -> String {
        let mut out = String::new();
        for (run, shown) in &self.runs {
            out.push_str(&run.shown(shown));
        }
        out
    }

    /// The calls, from the first to the last: the source of each, what is kept
    /// of it, and the nodes it ran on.
    pub(super) fn each(&self) -> impl Iterator<Item = (&Source, &Entry, &BTreeSet<NodeId>)> {
        let runs = self.runs.iter();
        runs.map(|(run, shown)| (&run.source, &shown.entry, &shown.nodes))
    }

    /// What has logs, whether or not they were asked for.
    pub(super) fn sources(&self) -> impl Iterator<Item = &Source> {
        self.sources.iter()
    }

    /// What is missing from the calls, a line for each node that lacks some.
    #[must_use]
    pub(super) fn missing(&self) -> Vec<String> {
        let dropped = self.dropped.iter().map(|(node, count)| {
            format!("{node} kept no logs of {count} calls: more was logged than it keeps up with")
        });
        let lines = dropped.chain(self.silence.lines());
        lines.chain(self.lack.clone()).collect()
    }
}

impl Run {
    fn of(source: &Source, entry: &Entry) -> Self {
        Self {
            at: entry.at(),
            source: source.clone(),
            said: entry.to_string(),
            before: 0,
        }
    }

    /// The run, with when it was and where it ran as `shown` tells, as text.
    fn shown(&self, shown: &Shown) -> String {
        let at = Written::at(Deadline::from_millis(self.at.millis()));
        let nodes: Vec<String> = shown.nodes.iter().map(ToString::to_string).collect();
        let nodes = nodes.join(",");
        let (called, printed) = self.said.split_once('\n').unwrap_or((&self.said, ""));
        let took = shown.entry.took();
        let took = took.map_or_else(String::new, |took| format!(" {}ms", took.as_millis()));
        format!("{at:.3} {called}{took} on {nodes}\n{printed}")
    }
}

/// The calls that were shown lately.
pub(super) struct Seen {
    /// No call before this moment is new.
    from: Moment,
    shown: Gathered,
}

impl Seen {
    pub(super) const fn from(from: Moment, shown: Gathered) -> Self {
        Self { from, shown }
    }

    /// Those of `gathered`, the calls since `since`, that were not shown yet:
    /// from now on they were.
    pub(super) fn new_of(&mut self, mut gathered: Gathered, since: Moment) -> Gathered {
        gathered.drop_before(self.from);
        gathered.drop_seen(&self.shown);
        self.shown.drop_before(since);
        self.shown.add(&gathered);
        gathered
    }
}

#[cfg(test)]
mod tests {
    use std::slice::from_ref;
    use std::time::Duration;

    use oleaph_consensus::NodeId;
    use oleaph_logs::{Entry, Level, Lines, Moment, Outcome, RequestId, Trigger, Work};

    use super::{Gathered, Seen, Source, Untold};

    const AT: u64 = 1_798_444_993_120;

    /// A call that began `after` milliseconds after [`AT`] and printed `text`.
    fn call(after: u64, text: &str) -> Entry {
        let mut lines = Lines::NONE;
        lines.push(Level::Info, text);
        let at = Moment::from_millis(AT.saturating_add(after));
        let work = Work::new([0xAB; 32], Trigger::Http, "/pay");
        Entry::new(at, work, Outcome::Answered(500), lines)
            .of(RequestId::hashed([1; 16]))
            .on(3)
            .costing(Duration::from_millis(12), 1)
    }

    fn shop() -> Source {
        "shop".parse().unwrap()
    }

    /// What nodes told: `calls`, those of a node each.
    fn gathered(calls: &[&[Entry]]) -> Gathered {
        let mut gathered = Gathered::default();
        for (node, entries) in (1..).zip(calls) {
            gathered.keep(NodeId::new(node), &shop(), entries.to_vec());
        }
        gathered
    }

    #[test]
    fn where_nobody_was_asked_is_told_of() {
        let mut gathered = gathered(&[&[call(0, "a")]]);
        assert_eq!(gathered.missing(), Vec::<String>::new());
        gathered.lack(Some("where shop was before is not known".to_owned()));
        assert_eq!(gathered.missing(), ["where shop was before is not known"]);
    }

    #[test]
    fn a_call_is_shown_with_what_it_printed() {
        let entry = call(0, "a");
        let shown = gathered(&[from_ref(&entry)]).calls();
        let said = entry.to_string();
        let called = said.lines().next().unwrap();
        let heading = format!("2026-12-28T08:03:13.120Z {called} 12ms on n1");
        assert_eq!(shown, format!("{heading}\n    info   a\n"));
    }

    //= docs/apps.md#read-its-logs
    //# in a `bft` space on every member: `on n1,n2,n3,n4`
    #[test]
    fn a_call_that_ran_on_several_nodes_is_shown_once() {
        let (one, other) = (call(0, "same"), call(0, "differs"));
        let slow = one.clone().costing(Duration::from_secs(1), 1);
        let both = gathered(&[
            &[one.clone(), call(5, "later")],
            &[slow],
            &[other],
            &[one.clone(), one],
        ]);
        assert_eq!(both.runs.len(), 4);
        let counts: Vec<usize> = both.each().map(|(.., nodes)| nodes.len()).collect();
        assert_eq!(counts, [1, 3, 1, 1]);
        let shown = both.calls();
        let on: Vec<&str> = shown
            .lines()
            .filter_map(|line| line.split_once("ms on "))
            .map(|(_, nodes)| nodes)
            .collect();
        assert_eq!(on, ["n3", "n1,n2,n4", "n4", "n1"], "{shown}");
    }

    #[test]
    fn the_last_calls_are_kept_and_those_seen_are_not_new() {
        let all = [call(0, "a"), call(1, "b"), call(2, "c")];
        let mut last = gathered(&[&all]);
        last.keep_last(2);
        assert_eq!(last, gathered(&[&all[1..]]));
        let mut new = gathered(&[&all]);
        new.drop_seen(&last);
        assert_eq!(new, gathered(&[&all[..1]]));
        new.add(&last);
        assert_eq!(new, gathered(&[&all]));
        new.drop_before(Moment::from_millis(AT + 2));
        assert_eq!(new, gathered(&[&all[2..]]));
    }

    #[test]
    fn a_call_before_the_first_shown_is_new_unless_it_was_left_out() {
        let began = Moment::from_millis(AT + 9);
        let shown = gathered(&[&[call(1, "b"), call(2, "c")]]);
        assert_eq!(shown.new_from(3, began), Moment::from_millis(0));
        assert_eq!(shown.new_from(2, began), Moment::from_millis(AT + 1));
        assert_eq!(Gathered::default().new_from(0, began), began);
    }

    //= docs/apps.md#read-its-logs
    //# `--follow` goes on with what comes.
    #[test]
    fn what_comes_later_is_shown_once() {
        let at = |after| Moment::from_millis(AT + after);
        let all = [
            call(0, "left out"),
            call(1, "b"),
            call(2, "c"),
            call(3, "d"),
        ];
        let mut seen = Seen::from(at(1), gathered(&[&all[1..2]]));
        let new = seen.new_of(gathered(&[&all[..3]]), at(0));
        assert_eq!(new, gathered(&[&all[2..3]]));
        assert_eq!(seen.shown, gathered(&[&all[1..3]]));
        let newer = seen.new_of(gathered(&[&all[2..]]), at(2));
        assert_eq!(newer, gathered(&[&all[3..]]));
        assert_eq!(
            seen.shown,
            gathered(&[&all[2..]]),
            "older ones are forgotten"
        );
    }

    #[test]
    fn a_node_that_tells_nothing_is_named() {
        let mut gathered = Gathered::default();
        assert!(!gathered.is_barred(), "nobody was asked");
        gathered.take(NodeId::new(1), Err(Untold::Barred));
        assert!(gathered.is_barred());
        gathered.take(NodeId::new(2), Err(Untold::Silent("timed out".to_owned())));
        gathered.take(NodeId::new(3), Err(Untold::Failed("no disk".to_owned())));
        assert!(!gathered.is_barred());
        gathered.pass(NodeId::new(4), 3);
        gathered.pass(NodeId::new(4), 4);
        gathered.pass(NodeId::new(5), 0);
        assert_eq!(
            gathered.missing(),
            [
                "n4 kept no logs of 7 calls: more was logged than it keeps up with",
                "n1 tells this client nothing of the space",
                "n2 did not answer: timed out",
                "n3 could not look: no disk",
            ]
        );
    }
}
