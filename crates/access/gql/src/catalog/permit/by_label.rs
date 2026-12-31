//! What permits of one kind come to, by the numbers of the labels and the
//! properties that they are of.

use std::collections::{BTreeMap, BTreeSet};
use std::io;

use lara_graph::{EdgeLabel, NodeLabel};
use oleaph_codec::{DecodeError, Reader, put_count};
use oleaph_data::PropertyId;

use super::criterion::Criterion;
use super::rule::{Names, Rule, RuleId, Rules};
use super::{Allowed, Extent, Permit, Right, Selected};
use crate::catalog::layout::Layouts;

const NONE: u8 = 0;
const ALL: u8 = 1;
const THESE: u8 = 2;

/// The properties that may be read of something.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Readable {
    /// All of them.
    All,
    /// These.
    These(BTreeSet<PropertyId>),
}

impl Default for Readable {
    fn default() -> Self {
        Self::These(BTreeSet::new())
    }
}

impl Readable {
    fn has(&self, property: PropertyId) -> bool {
        match self {
            Self::All => true,
            Self::These(these) => these.contains(&property),
        }
    }

    /// What `self` or `other` has.
    fn or(self, other: &Self) -> Self {
        match (self, other) {
            (Self::These(these), Self::These(others)) => Self::These(&these | others),
            (Self::All, _) | (_, Self::All) => Self::All,
        }
    }

    fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        match self {
            Self::All => out.push(ALL),
            Self::These(these) => {
                out.push(THESE);
                put_count(out, these.len())?;
                let numbers = these.iter().map(|property| property.get());
                out.extend(numbers.flat_map(u16::to_le_bytes));
            }
        }
        Ok(())
    }

    /// What `tag` and what is ahead in `reader` say.
    fn decode(tag: u8, reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match tag {
            ALL => Ok(Self::All),
            THESE => {
                let these = (0..reader.read::<u32>()?).map(|_| reader.read());
                let these = these.map(|number| number.map(PropertyId::new));
                these.collect::<Result<_, _>>().map(Self::These)
            }
            other => Err(DecodeError::Tag(other)),
        }
    }
}

/// Of which of those that carry a label something is so.
#[derive(Debug, Clone, PartialEq, Eq)]
enum When {
    /// Of all.
    Always,
    /// Of those for which one of these rules holds.
    If(BTreeSet<RuleId>),
}

impl When {
    fn holds(&self, held: &BTreeSet<RuleId>) -> bool {
        match self {
            Self::Always => true,
            Self::If(rules) => !rules.is_disjoint(held),
        }
    }

    /// The rules it goes by.
    fn rules(&self) -> impl Iterator<Item = RuleId> {
        let rules = match self {
            Self::Always => None,
            Self::If(rules) => Some(rules),
        };
        rules.into_iter().flatten().copied()
    }

    /// Appends `0 | 1 count u32 u32(rule)*`.
    fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        match self {
            Self::Always => out.push(0),
            Self::If(rules) => {
                out.push(1);
                put_count(out, rules.len())?;
                for rule in rules {
                    rule.encode(out);
                }
            }
        }
        Ok(())
    }

    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match reader.read::<u8>()? {
            0 => Ok(Self::Always),
            1 => {
                let rules = (0..reader.read::<u32>()?).map(|_| RuleId::decode(reader));
                rules.collect::<Result<_, _>>().map(Self::If)
            }
            other => Err(DecodeError::Tag(other)),
        }
    }
}

/// What is seen of those that carry a label.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Shown {
    /// Which of them are.
    see: When,
    /// What may be read of these.
    read: Readable,
    /// And what besides, of those for which a rule holds.
    more: BTreeMap<RuleId, Readable>,
}

impl Shown {
    /// What `see` is of, with nothing to read.
    const fn new(see: When) -> Self {
        Self {
            see,
            read: Readable::These(BTreeSet::new()),
            more: BTreeMap::new(),
        }
    }

    /// Whether one of them of which the rules `held` hold is seen.
    fn is_seen(&self, held: &BTreeSet<RuleId>) -> bool {
        self.see.holds(held)
    }

    /// The rules of which one has to hold for that; `None` when all are seen.
    pub(super) const fn seen_by(&self) -> Option<&BTreeSet<RuleId>> {
        match &self.see {
            When::Always => None,
            When::If(rules) => Some(rules),
        }
    }

    /// What has to be so of one for it to be seen, of which `rule` says when one
    /// of the rules holds; `None` when it does not say.
    fn seen_when(&self, rule: impl Fn(RuleId) -> Option<Criterion>) -> Option<Criterion> {
        let by = |rules: &BTreeSet<RuleId>| any(rules.iter().copied().map(rule));
        self.seen_by().map_or_else(|| Some(always()), by)
    }

    /// Adds that `read` may be read of those of which `when` says so.
    fn add(&mut self, read: &Readable, when: When) {
        let more = |held: &mut Readable| *held = std::mem::take(held).or(read);
        match when {
            When::Always => more(&mut self.read),
            When::If(rules) => {
                for rule in rules {
                    more(self.more.entry(rule).or_default());
                }
            }
        }
    }

    /// Whether one of them that is seen shows what is under `property`, where
    /// the rules `held` hold.
    fn reads(&self, held: &BTreeSet<RuleId>, property: PropertyId) -> bool {
        let mut more = self.more.iter();
        self.read.has(property)
            || more.any(|(rule, read)| held.contains(rule) && read.has(property))
    }

    /// Whether it shows all that it has.
    fn reads_all(&self, held: &BTreeSet<RuleId>) -> bool {
        let mut more = self.more.iter();
        self.read == Readable::All
            || more.any(|(rule, read)| held.contains(rule) && *read == Readable::All)
    }

    /// The rules by which one that is seen shows what is under `property`;
    /// `None` when all do.
    fn read_by(&self, property: PropertyId) -> Option<impl Iterator<Item = RuleId>> {
        let more = self.more.iter();
        let by = more.filter_map(move |(rule, read)| read.has(property).then_some(*rule));
        (!self.read.has(property)).then_some(by)
    }

    /// Whether all of them that are seen do.
    fn always_reads(&self, property: PropertyId) -> bool {
        let by = |rule: &RuleId| {
            let more = self.more.get(rule);
            more.is_some_and(|read| read.has(property))
        };
        self.read.has(property)
            || match &self.see {
                When::Always => false,
                When::If(rules) => rules.iter().all(by),
            }
    }

    /// Whether some of them may.
    fn may_read(&self, property: PropertyId) -> bool {
        self.each().any(|read| read.has(property))
    }

    /// What may be read, of all that are seen and by each rule.
    fn each(&self) -> impl Iterator<Item = &Readable> {
        std::iter::once(&self.read).chain(self.more.values())
    }

    /// The rules it goes by.
    pub(super) fn rules(&self) -> impl Iterator<Item = RuleId> {
        self.see.rules().chain(self.more.keys().copied())
    }

    /// Appends `when | readable | count u32 (u32(rule) readable)*`.
    fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        self.see.encode(out)?;
        self.read.encode(out)?;
        put_count(out, self.more.len())?;
        for (rule, read) in &self.more {
            rule.encode(out);
            read.encode(out)?;
        }
        Ok(())
    }

    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let see = When::decode(reader)?;
        let read = Readable::decode(reader.read()?, reader)?;
        let more = (0..reader.read::<u32>()?).map(|_| {
            let rule = RuleId::decode(reader)?;
            Ok((rule, Readable::decode(reader.read()?, reader)?))
        });
        Ok(Self {
            see,
            read,
            more: more.collect::<Result<_, DecodeError>>()?,
        })
    }
}

/// What is seen of the vertices, or of the edges, by their labels.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ByLabel<L> {
    /// What may be read of each, whatever its labels, if all are seen.
    all: Option<Readable>,
    /// What is seen for each label for which something is.
    labels: BTreeMap<L, Shown>,
    /// The labels for which nothing is, all or not: what carried them is gone,
    /// or about to go.
    gone: BTreeSet<L>,
}

/// How a permit counts among others of one kind.
#[derive(Debug, Clone, Copy)]
pub(super) enum Share<'r> {
    /// It is of another kind.
    Nothing,
    /// It is of what is selected, whatever that has.
    There,
    /// It is of these properties, where another permit is of what has them.
    Has(&'r Extent),
    /// It is of what is selected, and of these properties.
    Both(&'r Extent),
}

impl<'r> Share<'r> {
    const fn is_there(self) -> bool {
        matches!(self, Self::There | Self::Both(_))
    }

    const fn extent(self) -> Option<&'r Extent> {
        match self {
            Self::Has(extent) | Self::Both(extent) => Some(extent),
            Self::Nothing | Self::There => None,
        }
    }
}

/// What is so of everything.
const fn always() -> Criterion {
    Criterion::All(Vec::new())
}

/// That one of `some` is so; `None` when one of them cannot be told.
fn any(some: impl Iterator<Item = Option<Criterion>>) -> Option<Criterion> {
    some.collect::<Option<_>>().map(Criterion::Any)
}

/// What permits are being made of: the names that they go by, and the rules so
/// far.
pub(super) struct Making<'n> {
    names: Names<'n>,
    rules: Rules,
}

impl<'n> Making<'n> {
    pub(super) fn by(names: Names<'n>) -> Self {
        let rules = Rules::default();
        Self { names, rules }
    }

    /// The rules, by a catalog that has `layouts`.
    pub(super) fn into_rules(self, layouts: impl FnOnce() -> Layouts) -> Rules {
        self.rules.with(layouts)
    }

    /// What `allowed` comes to of the vertices, and of the edges, where each
    /// permit counts by its right as `share` says.
    pub(super) fn both(
        &mut self,
        allowed: &Allowed,
        share: impl Fn(&Right) -> Share<'_>,
    ) -> (ByLabel<NodeLabel>, ByLabel<EdgeLabel>) {
        let [of_nodes, of_edges, _] = self.names;
        let node = |of: &Selected| match of {
            Selected::Nodes(name) => of_nodes.number(name).map(NodeLabel::new),
            Selected::AllNodes | Selected::AllEdges | Selected::Edges(_) => None,
        };
        let edge = |of: &Selected| match of {
            Selected::Edges(name) => of_edges.number(name).map(EdgeLabel::new),
            Selected::AllNodes | Selected::AllEdges | Selected::Nodes(_) => None,
        };
        (
            ByLabel::new((allowed, &share), self, &Selected::AllNodes, node),
            ByLabel::new((allowed, &share), self, &Selected::AllEdges, edge),
        )
    }

    /// What `permit` is of, by the rule of its condition: `None` when it is of
    /// nothing.
    fn when(&mut self, permit: &Permit) -> Option<When> {
        let Some(condition) = permit.condition() else {
            return Some(When::Always);
        };
        let rule = self.rules.place(Rule::of(condition, self.names)?)?;
        Some(When::If(BTreeSet::from([rule])))
    }

    fn read(&self, extent: &Extent) -> Readable {
        let [_, _, properties] = self.names;
        match extent {
            Extent::All => Readable::All,
            Extent::Property(name) => {
                let property = properties.number(name).map(PropertyId::new);
                Readable::These(property.into_iter().collect())
            }
        }
    }
}

impl<L: Ord + Copy> ByLabel<L> {
    /// What `allowed` comes to of what `all` selects, and of what `one`
    /// selects by a label, where each permit counts as `share` says.
    fn new(
        (allowed, share): (&Allowed, &impl Fn(&Right) -> Share<'_>),
        making: &mut Making<'_>,
        all: &Selected,
        one: impl Fn(&Selected) -> Option<L>,
    ) -> Self {
        let of_all = || {
            let permits = allowed.iter().filter(|permit| permit.of() == all);
            permits.map(|permit| share(permit.right()))
        };
        let is_all = of_all().any(Share::is_there);
        let whole = of_all().filter_map(Share::extent);
        let whole = whole.fold(Readable::default(), |whole, extent| {
            whole.or(&making.read(extent))
        });
        let of_one = || {
            let permits = allowed.iter();
            permits.filter_map(|permit| Some((one(permit.of())?, share(permit.right()), permit)))
        };

        let mut labels = BTreeMap::<L, Shown>::new();
        for (label, of_it, permit) in of_one() {
            let when = if is_all {
                of_it.extent().map(|_| When::Always)
            } else if of_it.is_there() {
                making.when(permit)
            } else {
                None
            };
            let Some(when) = when else { continue };
            let shown = labels.entry(label);
            let shown = shown.or_insert_with(|| Shown::new(When::If(BTreeSet::new())));
            match (&mut shown.see, when) {
                (When::If(rules), When::If(others)) => rules.extend(others),
                (see, When::Always) => *see = When::Always,
                (When::Always, When::If(_)) => {}
            }
        }
        // What may be read of something is of no use to whoever may not see
        // that it is there.
        for (label, of_it, permit) in of_one() {
            if let Some(extent) = of_it.extent()
                && let Some(shown) = labels.get_mut(&label)
                && let Some(when) = making.when(permit)
            {
                shown.add(&making.read(extent), when);
            }
        }
        for shown in labels.values_mut() {
            shown.read = std::mem::take(&mut shown.read).or(&whole);
        }
        Self {
            all: is_all.then_some(whole),
            labels,
            gone: BTreeSet::new(),
        }
    }

    /// The same, where nothing counts for any of `gone`.
    pub(super) fn without(self, gone: impl IntoIterator<Item = L>) -> Self {
        let gone = gone.into_iter().collect();
        Self { gone, ..self }
    }

    /// Whether all of them count, whatever their labels.
    pub(super) fn has_all(&self) -> bool {
        self.is_open() && self.gone.is_empty()
    }

    /// Whether all of them count but for those of which the labels are gone.
    pub(super) const fn is_open(&self) -> bool {
        self.all.is_some()
    }

    /// The labels for which something does.
    pub(super) fn labels(&self) -> impl Iterator<Item = L> {
        self.labels.keys().copied()
    }

    /// What does for `label`.
    pub(super) fn get(&self, label: L) -> Option<&Shown> {
        self.labels.get(&label)
    }

    /// The properties that are named, for some of them or all.
    pub(super) fn named(&self) -> impl Iterator<Item = PropertyId> {
        let shown = self.labels.values().flat_map(Shown::each);
        let named = self.all.iter().chain(shown).filter_map(|read| match read {
            Readable::All => None,
            Readable::These(these) => Some(these),
        });
        named.flatten().copied()
    }

    /// Whether something that carries `label` may be seen for that.
    pub(super) fn may_see(&self, label: L) -> bool {
        !self.gone.contains(&label) && (self.is_open() || self.labels.contains_key(&label))
    }

    /// Whether what carries `label` is seen for that where the rules `held`
    /// hold.
    pub(super) fn sees(&self, label: L, held: &BTreeSet<RuleId>) -> bool {
        let shown = self.labels.get(&label);
        !self.gone.contains(&label)
            && (self.is_open() || shown.is_some_and(|shown| shown.is_seen(held)))
    }

    /// Whether `property` may be read of what is seen for `labels`, where the
    /// rules `held` hold.
    pub(super) fn reads(
        &self,
        labels: &[L],
        held: &BTreeSet<RuleId>,
        property: PropertyId,
    ) -> bool {
        let mut by_label = labels.iter().filter_map(|label| self.labels.get(label));
        self.all_read(property) || by_label.any(|shown| shown.reads(held, property))
    }

    fn all_read(&self, property: PropertyId) -> bool {
        self.all.iter().any(|all| all.has(property))
    }

    /// Whether all properties may be read of what is seen for `label`, where
    /// the rules `held` hold.
    pub(super) fn reads_all(&self, label: L, held: &BTreeSet<RuleId>) -> bool {
        let is_all = |read: &Readable| *read == Readable::All;
        let shown = self.labels.get(&label);
        self.all.iter().any(is_all) || shown.is_some_and(|shown| shown.reads_all(held))
    }

    /// Whether `property` may be read of all that is seen for `label`.
    pub(super) fn always_reads(&self, label: L, property: PropertyId) -> bool {
        let shown = self.labels.get(&label);
        self.all_read(property) || shown.is_some_and(|shown| shown.always_reads(property))
    }

    /// What has to be so of something that carries `label` for it to be seen for
    /// that and show what it has under `property`, of which `rule` says when one
    /// of the rules holds, and `carries` when it carries another label; `None`
    /// when one of them does not say, or nothing is said of `label` itself.
    pub(super) fn reads_when(
        &self,
        (label, property): (L, PropertyId),
        rule: impl Fn(RuleId) -> Option<Criterion>,
        carries: impl Fn(L) -> Option<Criterion>,
    ) -> Option<Criterion> {
        let seen = self.labels.get(&label)?.seen_when(&rule)?;
        if self.always_reads(label, property) {
            return Some(seen);
        }
        let reads = self.labels.iter();
        let reads = reads.filter(|(_, shown)| shown.may_read(property));
        let reads = any(reads.map(|(own, shown)| {
            let read = match shown.read_by(property) {
                None => always(),
                Some(rules) => any(rules.map(&rule))?,
            };
            if *own == label {
                return Some(read);
            }
            let seen_by_it = shown.seen_when(&rule)?;
            Some(Criterion::All(vec![carries(*own)?, seen_by_it, read]))
        }))?;
        Some(Criterion::All(vec![seen, reads]))
    }

    /// Whether it may be of some of it.
    pub(super) fn may_read(&self, label: L, property: PropertyId) -> bool {
        let shown = self.labels.get(&label);
        self.all_read(property) || shown.is_some_and(|shown| shown.may_read(property))
    }

    pub(super) fn reads_somewhere(&self, property: PropertyId) -> bool {
        let mut labels = self.labels.values();
        self.all_read(property) || labels.any(|shown| shown.may_read(property))
    }

    /// Appends it, each label by its `number`, those that are gone last.
    pub(super) fn encode(&self, out: &mut Vec<u8>, number: impl Fn(L) -> u16) -> io::Result<()> {
        match &self.all {
            None => out.push(NONE),
            Some(all) => all.encode(out)?,
        }
        put_count(out, self.labels.len())?;
        for (label, shown) in &self.labels {
            out.extend_from_slice(&number(*label).to_le_bytes());
            shown.encode(out)?;
        }
        put_count(out, self.gone.len())?;
        out.extend(
            self.gone
                .iter()
                .flat_map(|label| number(*label).to_le_bytes()),
        );
        Ok(())
    }

    /// Reads what [`Self::encode`] wrote, where a number is that of the label
    /// that `label` says.
    pub(super) fn decode(
        reader: &mut Reader<'_>,
        label: impl Fn(u16) -> L,
    ) -> Result<Self, DecodeError> {
        let all = match reader.read()? {
            NONE => None,
            tag => Some(Readable::decode(tag, reader)?),
        };
        let labels =
            (0..reader.read::<u32>()?).map(|_| Ok((label(reader.read()?), Shown::decode(reader)?)));
        let labels = labels.collect::<Result<_, DecodeError>>()?;
        let gone = (0..reader.read::<u32>()?).map(|_| Ok(label(reader.read()?)));
        Ok(Self {
            all,
            labels,
            gone: gone.collect::<Result<_, DecodeError>>()?,
        })
    }
}

#[cfg(test)]
pub(super) mod tests {
    use oleaph_data::PropertyId;
    use proptest::collection::{btree_map, btree_set};
    use proptest::prelude::*;

    use super::{ByLabel, Readable, RuleId, Shown, When};

    fn readables() -> impl Strategy<Value = Readable> {
        let these = btree_set(any::<u16>().prop_map(PropertyId::new), 0..4);
        prop_oneof![Just(Readable::All), these.prop_map(Readable::These)]
    }

    fn rules() -> impl Strategy<Value = RuleId> {
        (0_u32..4).prop_map(RuleId::new)
    }

    fn shown() -> impl Strategy<Value = Shown> {
        let see = prop_oneof![
            Just(When::Always),
            btree_set(rules(), 0..3).prop_map(When::If),
        ];
        let more = btree_map(rules(), readables(), 0..3);
        (see, readables(), more).prop_map(|(see, read, more)| Shown { see, read, more })
    }

    pub(in crate::catalog::permit) fn by_label<L: Ord + std::fmt::Debug>(
        label: impl Fn(u16) -> L + Clone + 'static,
    ) -> impl Strategy<Value = ByLabel<L>> {
        let gone = btree_set(any::<u16>().prop_map(label.clone()), 0..3);
        let labels = btree_map(any::<u16>().prop_map(label), shown(), 0..4);
        let all = prop::option::of(readables());
        (all, labels, gone).prop_map(|(all, labels, gone)| ByLabel { all, labels, gone })
    }
}
