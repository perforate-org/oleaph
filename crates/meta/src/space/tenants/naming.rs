//! How the directory names the spaces it opens: as they were asked for, or
//! with a tag of its own at the end.
//!
//! Where anyone opens spaces, the first to ask for a name would have it, and
//! whoever waits for one to be erased would get what still leads to it. So
//! such a directory puts a hyphen and [`LENGTH`] letters after each name. They
//! spell the number of the space, which no other ever has, so that no name
//! comes back, and none is another's to take.
//!
//! Nobody has to be kept from foretelling a tag, as whoever knows the next one
//! still cannot open what goes by another's. The numbers are only scattered, so
//! that names opened one after another do not look alike: the tags of two
//! spaces differ in more than one letter unless some 327 million were opened
//! between them.
//!
//! The tag tells the number, so that whoever has the name reads the space's
//! entry at once. What is kept under a key of its own instead is what its owner
//! asked for, so that asking again finds the same space.

use oleaph_bft::Tenant;
use oleaph_crypto::Principal;

use super::{NAMES, Unlistable};
use crate::SpaceName;

/// Where the number of a space is by its owner and what they asked for.
const ASKED: &[u8] = b"tenants/asked/";

/// What tags are written in: neither vowels, which would spell words, nor
/// what is read as another.
const LETTERS: &[u8] = b"23456789bcdfghjkmnpqrstvwxyz";

/// How many letters a tag has.
const LENGTH: usize = 7;

/// How many tags there are: so many letters, to the power of the length.
const TAGS: u64 = 13_492_928_512;

/// What a number is multiplied by, modulo [`TAGS`], to scatter it. Of some
/// twenty thousand tried, the one that keeps those that differ in one letter
/// the furthest apart.
const SCATTER: u64 = 9_713_518_487;

/// What undoes [`SCATTER`]: its inverse.
const GATHER: u64 = 7_446_177_831;

/// What a directory calls the spaces it opens.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum Naming {
    /// What they were asked for by, which only one goes by.
    #[default]
    AsAsked,
    /// That, and a tag no other ever has: `shop-r6f6zyk`.
    Tagged,
}

/// Where a directory has the number of the space that goes by a name.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Sought {
    /// Under this key, which [`Tenants::number`](super::Tenants::number) reads.
    Under(Vec<u8>),
    /// In the name itself. The space of this number may go by another.
    Is(Tenant),
    /// Nowhere: it opens none by such a name.
    Nowhere,
}

impl Naming {
    /// Where the number is of the space that goes by `name`.
    #[must_use]
    pub fn sought(self, name: &SpaceName) -> Sought {
        match self {
            Self::AsAsked => Sought::Under(named(name)),
            Self::Tagged => {
                untagged(name).map_or(Sought::Nowhere, |(_, tenant)| Sought::Is(tenant))
            }
        }
    }

    /// The key of the number of the space that `owner` asked for by `asked`,
    /// which [`Tenants::number`](super::Tenants::number) reads. Where spaces go
    /// by just that, it may be another's.
    #[must_use]
    pub fn key(self, asked: &SpaceName, owner: Principal) -> Vec<u8> {
        match self {
            Self::AsAsked => named(asked),
            Self::Tagged => asked_by(owner, asked.as_str()),
        }
    }

    /// Whether a space may be asked for by `asked`: with a tag, that has to
    /// leave room for it.
    #[must_use]
    pub fn takes(self, asked: &SpaceName) -> bool {
        self.given(asked, Tenant::new(1)).is_ok()
    }

    /// What `tenant` goes by, asked for by `asked`.
    pub(super) fn given(self, asked: &SpaceName, tenant: Tenant) -> Result<SpaceName, Unlistable> {
        match self {
            Self::AsAsked => Ok(asked.clone()),
            Self::Tagged => {
                let tag = tag(tenant).ok_or(Unlistable::Exhausted)?;
                let given = format!("{asked}-{tag}").parse();
                given.map_err(|_| Unlistable::Lengthy(asked.clone()))
            }
        }
    }

    /// The key under which the number is of the space of `owner` that goes by
    /// `name`: [`Naming::key`] of what it was asked for by.
    pub(super) fn key_of(self, name: &SpaceName, owner: Principal) -> Vec<u8> {
        match self {
            Self::AsAsked => named(name),
            Self::Tagged => asked_by(owner, untagged(name).map_or("", |(asked, _)| asked)),
        }
    }
}

/// The key of the number of the one space that goes by `name`.
fn named(name: &SpaceName) -> Vec<u8> {
    [NAMES, name.as_str().as_bytes()].concat()
}

/// The key of the number of the space that `owner` asked for by `asked`. No
/// name has a slash, so that no two make the same.
fn asked_by(owner: Principal, asked: &str) -> Vec<u8> {
    [ASKED, asked.as_bytes(), b"/", owner.as_bytes()].concat()
}

/// The tag of `tenant`; `None` once there are no more.
fn tag(tenant: Tenant) -> Option<String> {
    let number = Some(tenant.get()).filter(|number| *number < TAGS)?;
    let letters = u64::try_from(LETTERS.len()).ok()?;
    let mut left = times(number, SCATTER)?;
    let mut tag = Vec::with_capacity(LENGTH);
    for _ in 0..LENGTH {
        let letter = usize::try_from(left.checked_rem(letters)?).ok()?;
        tag.push(char::from(*LETTERS.get(letter)?));
        left = left.checked_div(letters)?;
    }
    Some(tag.into_iter().rev().collect())
}

/// What the space that goes by `name` was asked for by, and the number its tag
/// spells; `None` when it ends with none.
fn untagged(name: &SpaceName) -> Option<(&str, Tenant)> {
    let (asked, tag) = name.as_str().rsplit_once('-')?;
    if tag.len() != LENGTH {
        return None;
    }
    let letters = u64::try_from(LETTERS.len()).ok()?;
    let scattered = tag.bytes().try_fold(0_u64, |read, byte| {
        let letter = LETTERS.iter().position(|letter| *letter == byte)?;
        read.checked_mul(letters)?
            .checked_add(u64::try_from(letter).ok()?)
    })?;
    Some((asked, Tenant::new(times(scattered, GATHER)?)))
}

/// `number` times `factor`, modulo [`TAGS`].
fn times(number: u64, factor: u64) -> Option<u64> {
    let product = u128::from(number).checked_mul(factor.into())?;
    product.checked_rem(TAGS.into())?.try_into().ok()
}

#[cfg(test)]
mod tests {
    use oleaph_bft::Tenant;
    use oleaph_crypto::Principal;
    use proptest::prelude::*;

    use super::{GATHER, LENGTH, LETTERS, Naming, SCATTER, Sought, TAGS, tag, times, untagged};
    use crate::SpaceName;

    fn name(name: &str) -> SpaceName {
        name.parse().unwrap()
    }

    fn principal(name: &str) -> Principal {
        Principal::from_bytes(name.as_bytes()).unwrap()
    }

    #[test]
    fn every_number_has_a_tag_of_its_own() {
        let letters = u64::try_from(LETTERS.len()).unwrap();
        assert_eq!(letters.pow(LENGTH.try_into().unwrap()), TAGS);
        assert_eq!(times(SCATTER, GATHER), Some(1), "one undoes the other");
        let tags = [1, 2, 3].map(|number| tag(Tenant::new(number)).unwrap());
        assert_eq!(tags, ["r6f6zyk", "gbtczx4", "6h7jzvn"]);
        assert!(tag(Tenant::new(TAGS - 1)).is_some(), "the last");
        assert_eq!(tag(Tenant::new(TAGS)), None);
    }

    #[test]
    fn tags_a_letter_apart_are_of_numbers_far_apart() {
        let letters = u64::try_from(LETTERS.len()).unwrap();
        let nearest = (0..7)
            .flat_map(|place| (1..letters).map(move |by| letters.pow(place) * by))
            .map(|apart| times(apart, GATHER).unwrap())
            .map(|apart| apart.min(TAGS - apart));
        assert_eq!(nearest.min(), Some(326_996_992));
    }

    #[test]
    fn a_name_without_a_tag_is_none_the_directory_gave() {
        for untagged in [
            "shop",
            "shop-r6f6zy",
            "shop-r6f6zyk2",
            "shop-r6f6zya",
            "shopr6f6zyk",
        ] {
            let sought = Naming::Tagged.sought(&name(untagged));
            assert_eq!(sought, Sought::Nowhere, "{untagged}");
        }
        let sought = Naming::AsAsked.sought(&name("shop"));
        assert_eq!(sought, Sought::Under(b"tenants/name/shop".to_vec()));
    }

    //= docs/shared-shards.md#tag-the-names
    //# The name you ask for has at most 55 characters.
    #[test]
    fn a_name_leaves_room_for_its_tag() {
        let [most, more] = [55, 56].map(|length| name(&"a".repeat(length)));
        assert!(Naming::Tagged.takes(&most));
        assert!(!Naming::Tagged.takes(&more));
        assert!(Naming::AsAsked.takes(&more));
        let why = Naming::Tagged.given(&more, Tenant::new(1)).unwrap_err();
        assert!(why.to_string().contains("too long"), "{why}");
    }

    #[test]
    fn what_was_asked_for_is_kept_for_each_owner() {
        let [ann, bob] = ["ann", "bob"].map(principal);
        let key = |owner| Naming::Tagged.key(&name("shop"), owner);
        assert_ne!(key(ann), key(bob));
        assert_eq!(
            Naming::AsAsked.key(&name("shop"), ann),
            Naming::AsAsked.key(&name("shop"), bob),
            "one name for all"
        );
    }

    proptest! {
        #[test]
        fn a_tagged_name_tells_what_it_was_made_of(
            asked in "[a-z]([a-z0-9-]{0,53}[a-z0-9])?",
            number in 0..TAGS,
        ) {
            let (asked, tenant) = (name(&asked), Tenant::new(number));
            let ann = principal("ann");
            for naming in [Naming::AsAsked, Naming::Tagged] {
                let given = naming.given(&asked, tenant).unwrap();
                prop_assert_eq!(naming.key_of(&given, ann), naming.key(&asked, ann));
            }
            let given = Naming::Tagged.given(&asked, tenant).unwrap();
            prop_assert_eq!(untagged(&given), Some((asked.as_str(), tenant)));
            prop_assert_eq!(Naming::Tagged.sought(&given), Sought::Is(tenant));
        }
    }
}
