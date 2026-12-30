//! What is to be permitted for something to be done.

use std::collections::{BTreeMap, BTreeSet};

use lara_graph::NodeLabel;
use oleaph_data::PropertyId;
use oleaph_graph::GlobalVertexId;

use super::wrote::{Fate, Origin, Touched, Wrote};
use crate::catalog::permit::rule::RuleId;
use crate::catalog::permit::writable::{Act, Carried, Writable};
use crate::row::element::Owner;
use crate::run::Broken;
use crate::run::fault::Fault;
use crate::run::graph::Graph;
use crate::spread::viewed::{Held, Judge};

/// The labels that vertices are seen for, before anything was done.
pub(super) type Labels = BTreeMap<GlobalVertexId, Vec<NodeLabel>>;

/// Of what of something an act is.
#[derive(Debug, Clone, Copy)]
enum Part {
    /// All of it.
    Whole,
    /// All of it, for any of its labels.
    Vertex,
    /// A label that it is to have from now on, with whatever else it has.
    Label(NodeLabel),
    /// What it has under a property.
    Property(PropertyId),
}

/// Something that is to be permitted.
#[derive(Debug, Clone)]
struct Want {
    act: Act,
    owner: Owner,
    /// The labels that it is permitted for, of a vertex.
    labels: Vec<NodeLabel>,
    part: Part,
}

impl Want {
    fn carried(&self) -> Carried<'_> {
        match self.owner {
            Owner::Node(_) => Carried::Node(&self.labels),
            Owner::Edge(edge) => Carried::Edge(edge.label()),
        }
    }

    /// Whether it is, where the rules `held` hold of it.
    fn is_permitted(&self, writable: &Writable, held: &BTreeSet<RuleId>) -> bool {
        match self.part {
            Part::Whole => writable.permits(self.act, self.carried(), held),
            Part::Vertex => writable.permits_any(self.act, &self.labels, held),
            Part::Label(label) => writable.permits_giving(label, held),
            Part::Property(property) => {
                writable.permits_for(self.act, (self.carried(), property), held)
            }
        }
    }
}

/// All that is to be permitted at one moment.
#[derive(Debug, Clone, Default)]
pub(super) struct Wants(Vec<Want>);

impl Wants {
    /// What is to be permitted before anything is done, and once all is, for
    /// it to be what someone `wrote` who saw vertices for `labels`.
    pub(super) fn of(wrote: &Wrote, labels: &Labels) -> [Self; 2] {
        let [mut before, mut after] = [Self::default(), Self::default()];
        for (owner, touched) in wrote.iter() {
            let had = owner.vertex().and_then(|vertex| labels.get(&vertex));
            let had = had.map(Vec::as_slice).unwrap_or_default();
            if touched.origin == Origin::There {
                before.leave(owner, touched, had);
            }
            // Nothing is left of what was written of the others.
            if touched.fate != Fate::Stays {
                continue;
            }
            if touched.origin == Origin::There {
                before.say((Act::Update, owner), touched, had);
            }
            after.come(owner, touched, &touched.labels(had));
        }
        [before, after]
    }

    /// What is to be permitted as well, once all is done, for no vertex to be
    /// out of sight that they `wrote` and did not delete: each may be changed
    /// further.
    pub(super) fn keep(&mut self, wrote: &Wrote, labels: &Labels) {
        for (owner, touched) in wrote.iter() {
            let had = owner.vertex().and_then(|vertex| labels.get(&vertex));
            if let Some(had) = had.filter(|_| touched.fate == Fate::Stays) {
                self.add((Act::Update, owner), &touched.labels(had), Part::Vertex);
            }
        }
    }

    fn add(&mut self, (act, owner): (Act, Owner), labels: &[NodeLabel], part: Part) {
        let labels = labels.to_vec();
        self.0.push(Want {
            act,
            owner,
            labels,
            part,
        });
    }

    /// What `touched` says of `owner`, which carries `labels`, is said.
    fn say(&mut self, by: (Act, Owner), touched: &Touched, labels: &[NodeLabel]) {
        for property in touched.written() {
            self.add(by, labels, Part::Property(property));
        }
    }

    /// `owner`, which `had` those labels, goes, or some of these do.
    fn leave(&mut self, owner: Owner, touched: &Touched, had: &[NodeLabel]) {
        let by = (Act::Delete, owner);
        if touched.fate == Fate::Goes {
            self.add(by, had, Part::Whole);
        }
        for label in had.iter().filter(|label| touched.taken.contains(label)) {
            self.add(by, &[*label], Part::Whole);
        }
    }

    /// `owner`, which has `labels` now, was made or written.
    fn come(&mut self, owner: Owner, touched: &Touched, labels: &[NodeLabel]) {
        match touched.origin {
            Origin::Made => {
                self.add((Act::Create, owner), labels, Part::Whole);
                self.say((Act::Create, owner), touched, labels);
            }
            Origin::There => {
                for label in &touched.given {
                    self.add((Act::Create, owner), &[*label], Part::Label(*label));
                }
                self.say((Act::Update, owner), touched, labels);
            }
        }
    }

    /// Nothing, unless some of it is not permitted by what is `writable` of the
    /// graph that `judge` goes by.
    pub(super) async fn permitted<G: Graph>(
        &self,
        writable: &Writable,
        judge: &Judge<'_, G>,
    ) -> Result<(), Broken<G::Error>> {
        let mut asked = Held::new();
        for want in &self.0 {
            for rule in writable.rules_of(want.act, want.carried()) {
                let _new = asked.entry(rule).or_default().insert(want.owner);
            }
        }
        let mut held: BTreeMap<Owner, BTreeSet<RuleId>> = BTreeMap::new();
        for (rule, owners) in judge.held(asked).await? {
            for owner in owners {
                let _new = held.entry(owner).or_default().insert(rule);
            }
        }
        let none = BTreeSet::new();
        let is_forbidden = |want: &&Want| {
            let held = held.get(&want.owner).unwrap_or(&none);
            !want.is_permitted(writable, held)
        };
        let forbidden = self.0.iter().find(is_forbidden);
        forbidden.map_or(Ok(()), |want| Err(Fault::Forbidden(want.act).into()))
    }
}
