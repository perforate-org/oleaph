//! The random values of heights, of which the shard's calls draw.
//!
//! Which height takes a value, and of which secrets it is made, follows from the
//! orders of the heights before it ([`Draws`]). The consensus of a member reads
//! them as it commits the heights, to have the values by when the ledger runs
//! them, and the ledger as it runs them ([`Chances`]).

use std::collections::BTreeSet;

use oleaph_beacon::{Draws, Sitting, Taken, Value};
use oleaph_shard::Applied;
use oleaph_storage::{Abort, Chance, Outcome};

use super::drawing::Drew;
use super::{Docket, Order};
use crate::checkpoint::Height;
use crate::committee::{Domain, Vouchers};

/// Sets what is signed here apart from all else a member signs.
const WORD: &[u8] = b"oleaph-beacon word";

/// What a member signs in `domain` to say `word` of dealt secrets.
pub(crate) fn statement(word: &[u8], domain: Domain) -> Vec<u8> {
    [domain.as_bytes().as_slice(), WORD, word].concat()
}

/// The committee of `vouchers`, as those who deal.
pub(crate) fn sitting(vouchers: &Vouchers) -> Sitting {
    let committee = vouchers.committee();
    let members = committee.members().collect();
    Sitting::new(vouchers.name(), members, committee.tolerance())
}

/// Whether one of `commands` asks for a random value of its height.
pub(crate) fn asks<'a>(commands: impl IntoIterator<Item = &'a Docket>) -> bool {
    let mut commands = commands.into_iter();
    commands.any(|command| Order::names_ask(command.as_bytes()))
}

/// Has `draws` read `height`, which the committee of `vouchers` committed with
/// `commands`: the place that it takes, if it asks for a value and there is one.
pub(crate) fn pass<'a>(
    (draws, sitting): (&mut Draws, &Sitting),
    (height, commands): (Height, impl IntoIterator<Item = &'a Docket> + Clone),
    vouchers: &Vouchers,
) -> Option<Taken> {
    draws.sits(sitting);
    for command in commands.clone() {
        if let Some((word, by)) = Order::as_deal(command.as_bytes()) {
            draws.hear((by.signer(), &word), sitting, || {
                let statement = statement(&word, vouchers.domain());
                let committee = vouchers.committee();
                let checked = committee.check(by.signer(), &statement, by.signature());
                checked.is_ok()
            });
        }
    }
    asks(commands).then(|| draws.take(height.get())).flatten()
}

/// What the calls of a ledger's heights draw of.
#[derive(Debug, Clone, Default)]
pub(crate) struct Chances {
    /// The secrets that the committee dealt.
    draws: Draws,
    /// What the calls of the height that runs draw of.
    chance: Chance,
    /// Whoever drew at that height, which had no value.
    undrawn: BTreeSet<Drew>,
}

/// Alike where they go on alike: the rest is of the height that runs.
impl PartialEq for Chances {
    fn eq(&self, other: &Self) -> bool {
        self.draws == other.draws
    }
}

impl Eq for Chances {}

impl From<Draws> for Chances {
    /// Those of a ledger that goes on from `draws`.
    fn from(draws: Draws) -> Self {
        Self {
            draws,
            ..Self::default()
        }
    }
}

impl Chances {
    /// Reads `height`, as [`pass`] does, before its commands run, with its
    /// random value `value`, if it has one: `None` if it takes the place of one
    /// that is not given.
    pub(crate) fn pass<'a>(
        &mut self,
        height: (Height, impl IntoIterator<Item = &'a Docket> + Clone),
        vouchers: &Vouchers,
        value: Option<Value>,
    ) -> Option<()> {
        self.undrawn.clear();
        let taken = pass((&mut self.draws, &sitting(vouchers)), height, vouchers);
        self.chance = match taken {
            Some(_) => Chance::Drawn(*value?.as_bytes()),
            None => Chance::Missing,
        };
        Some(())
    }

    /// What the calls of the height draw of.
    pub(crate) const fn chance(&self) -> Chance {
        self.chance
    }

    /// The random value of the height, if it has one.
    pub(crate) const fn drawn(&self) -> Option<[u8; 32]> {
        match self.chance {
            Chance::Drawn(value) => Some(value),
            Chance::Call | Chance::Given(_) | Chance::Missing | _ => None,
        }
    }

    /// Learns that a command, of which `drew` may draw, came to `applied`.
    pub(crate) fn learn(&mut self, drew: Option<Drew>, applied: &Applied) {
        if *applied == Applied::Data(Outcome::Aborted(Abort::Undrawn)) {
            self.undrawn.extend(drew);
        }
    }

    /// Whoever drew at the height it read last, which had no value: what they
    /// did came to nothing.
    pub(crate) fn take_undrawn(&mut self) -> BTreeSet<Drew> {
        std::mem::take(&mut self.undrawn)
    }

    /// What it has read of the secrets that values are made of.
    pub(crate) const fn draws(&self) -> &Draws {
        &self.draws
    }
}

#[cfg(test)]
impl Chances {
    /// Those of a ledger whose committee, that of `vouchers`, dealt.
    pub(crate) fn dealt(vouchers: &Vouchers) -> Self {
        use oleaph_beacon::Word;
        let (mut draws, sitting) = (Draws::default(), sitting(vouchers));
        draws.sits(&sitting);
        let _none = draws.take(0);
        let members: Vec<_> = vouchers.committee().members().collect();
        for (seed, dealer) in (1..).zip(members.iter().take(2)) {
            let root = crate::fixture::dealt(seed).0;
            let holds = members.iter().map(|by| (by, Word::Holds(0, root)));
            for (by, word) in std::iter::once((dealer, Word::Deals(0, root))).chain(holds) {
                draws.hear((*by, &word.encode()), &sitting, || true);
            }
        }
        draws.into()
    }
}

#[cfg(test)]
mod tests;
