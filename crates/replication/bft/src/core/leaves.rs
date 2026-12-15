//! A replica's own Leighton–Micali keys ([`lms`]): those it signs its
//! votes and proposals with once a decided block introduces them (see
//! [`vote`](crate::chain::vote)), how it made each, and what it asks its driver
//! to make.

use std::collections::BTreeMap;
use std::fmt;
use std::io::{self, Write};
use std::sync::Arc;

use oleaph_codec::{DecodeError, Reader};
use oleaph_crypto::SigningKey;
use oleaph_crypto::lms::{self, Height, Leaf};

use crate::chain::vote::{Ballot, Deed, Sign};
use crate::view::View;

/// What signs a replica's proposals and votes: a leaf of its newest key
/// that `ready` says a decided block introduces, or its identity key.
pub(crate) struct Signer<'a, F> {
    identity: &'a SigningKey,
    leaves: &'a Leaves,
    ready: F,
}

impl<'a, F: Fn(View, &lms::Public) -> bool> Signer<'a, F> {
    /// The signer with `identity` and `leaves`, which signs with a leaf
    /// of the key of a root from a view once `ready` says so of them.
    pub(crate) const fn new(identity: &'a SigningKey, leaves: &'a Leaves, ready: F) -> Self {
        Self {
            identity,
            leaves,
            ready,
        }
    }
}

impl<F: Fn(View, &lms::Public) -> bool> Sign for Signer<'_, F> {
    fn ballot(&self, view: View, step: Deed, message: &[u8]) -> Ballot {
        self.leaves
            .ballot(self.identity, (view, step), message, &self.ready)
    }
}

/// A replica's own LMS keys, by the view each starts in, with how it
/// made each, so that it can make it again after a restart. Views start
/// over in each epoch, so it holds the keys of one epoch: a key used in
/// two would sign two messages with the leaf of each view in both.
#[derive(Debug, Clone, Default)]
pub(crate) struct Leaves(BTreeMap<View, (Recipe, Arc<lms::Secret>)>);

impl Leaves {
    /// How many of a key's views it keeps in hand before it asks for the
    /// next key: half of them, so that the next is decided in time.
    /// Eight leaves a view leave a key of height 5 four views.
    const SPARE: u64 = 2;

    /// Holds `secret`, made by `recipe`, which signs from view `since`.
    pub(crate) fn hold(&mut self, since: View, recipe: Recipe, secret: Arc<lms::Secret>) {
        drop(self.0.insert(since, (recipe, secret)));
    }

    /// Lets go of every key: the epoch ended.
    pub(crate) fn clear(&mut self) {
        self.0.clear();
    }

    /// The view the newest key it holds starts in.
    pub(crate) fn last(&self) -> Option<View> {
        self.0.last_key_value().map(|(since, _)| *since)
    }

    /// The newest key it holds that `ready` says the others know, from
    /// before `view`, with its leaf for `step` of `view`: one past the
    /// key's last leaf if the key ran out, which signs nothing.
    fn usable(
        &self,
        view: View,
        step: Deed,
        ready: impl Fn(View, &lms::Public) -> bool,
    ) -> Option<(View, Leaf, &lms::Secret)> {
        self.0
            .range(..=view)
            .rev()
            .filter(|(since, (_, secret))| ready(**since, &secret.public()))
            .find_map(|(since, (_, secret))| {
                Some((*since, step.leaf(*since, view)?, secret.as_ref()))
            })
    }

    /// The ballot for `message` in `step` of `view`, as `at` names them:
    /// with a leaf of the newest key `ready` says the others know, or
    /// with `identity`.
    pub(crate) fn ballot(
        &self,
        identity: &SigningKey,
        at: (View, Deed),
        message: &[u8],
        ready: impl Fn(View, &lms::Public) -> bool,
    ) -> Ballot {
        let (view, step) = at;
        self.usable(view, step, ready)
            .and_then(|(since, leaf, secret)| {
                Some(Ballot::Leaf {
                    since,
                    signature: secret.sign(leaf, message)?,
                })
            })
            .unwrap_or_else(|| Ballot::Identity(identity.sign(message)))
    }

    /// Whether it needs a new key by `view`: it holds none, or the newest
    /// has fewer than a [`Self::SPARE`]th of its views left.
    pub(crate) fn short(&self, view: View) -> bool {
        self.0.last_key_value().is_none_or(|(since, (_, secret))| {
            let views = u64::from(secret.public().height().leaves())
                .checked_div(Deed::PER_VIEW)
                .unwrap_or_default();
            let used = view.get().saturating_sub(since.get());
            views.saturating_sub(used) < views.checked_div(Self::SPARE).unwrap_or_default()
        })
    }

    /// How it made each key, by the view each starts in.
    pub(crate) fn recipes(&self) -> impl Iterator<Item = (View, Recipe)> + '_ {
        self.0.iter().map(|(since, (recipe, _))| (*since, *recipe))
    }
}

/// How a replica's LMS key is made: the nonce its node's
/// [`Mint`](lms::Mint) makes it from, and its height.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Recipe {
    nonce: [u8; 16],
    height: Height,
}

impl Recipe {
    /// The key of `height` made from `nonce`, which must not repeat.
    #[must_use]
    pub const fn new(nonce: [u8; 16], height: Height) -> Self {
        Self { nonce, height }
    }

    /// The height.
    #[must_use]
    pub const fn height(&self) -> Height {
        self.height
    }

    /// Makes the key with `mint`: seconds for a tall tree.
    #[must_use]
    pub fn make(&self, mint: &lms::Mint) -> lms::Secret {
        mint.secret(&self.nonce, self.height)
    }

    pub(crate) fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        out.write_all(&self.nonce)?;
        out.write_all(&self.height.code().to_le_bytes())
    }

    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let nonce = reader
            .take(16)?
            .try_into()
            .map_err(|_| DecodeError::Invalid)?;
        let height = Height::of_code(reader.read()?).ok_or(DecodeError::Invalid)?;
        Ok(Self { nonce, height })
    }
}

/// What a replica asks its driver to make: a new LMS key, or one it made
/// before, which it lost as it stopped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Forge {
    /// A new key, of a height and nonce of the driver's choosing.
    Fresh,
    /// The key `recipe` makes, which signs from the view.
    Again(View, Recipe),
}

impl Forge {
    /// Makes the key it asks for with `mint`: the one its recipe makes,
    /// or a new one that `fresh` gives the recipe of, whose nonce the
    /// node never used before, if it gives one. A tall tree takes
    /// seconds.
    #[must_use]
    pub fn make(self, mint: &lms::Mint, fresh: impl FnOnce() -> Option<Recipe>) -> Option<Forged> {
        let recipe = match self {
            Self::Fresh => fresh()?,
            Self::Again(_, recipe) => recipe,
        };
        Some(Forged::new(self, recipe, recipe.make(mint)))
    }
}

/// An LMS key the driver made, as the replica asked with a [`Forge`].
#[derive(Clone)]
pub struct Forged {
    since: Option<View>,
    recipe: Recipe,
    secret: Arc<lms::Secret>,
}

impl Forged {
    /// The key `recipe` made, `secret`, for `forge`.
    #[must_use]
    pub fn new(forge: Forge, recipe: Recipe, secret: lms::Secret) -> Self {
        let since = match forge {
            Forge::Fresh => None,
            Forge::Again(since, _) => Some(since),
        };
        Self {
            since,
            recipe,
            secret: Arc::new(secret),
        }
    }

    /// The view it signs from, if it is a key made again, how it was
    /// made, and the key.
    pub(crate) fn into_parts(self) -> (Option<View>, Recipe, Arc<lms::Secret>) {
        (self.since, self.recipe, self.secret)
    }
}

impl PartialEq for Forged {
    /// The same recipe makes the same key.
    fn eq(&self, other: &Self) -> bool {
        (self.since, self.recipe) == (other.since, other.recipe)
    }
}

impl Eq for Forged {}

impl fmt::Debug for Forged {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Forged")
            .field("since", &self.since)
            .field("recipe", &self.recipe)
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use oleaph_codec::{DecodeError, Reader};
    use oleaph_consensus::NodeId;
    use oleaph_crypto::lms::{self, Height};

    use super::{Forge, Leaves, Recipe, Signer};
    use crate::chain::vote::{Ballot, Deed, Introduction, Introductions, Sign as _};
    use crate::fixture::{DOMAIN, committee, forged, key, mint};
    use crate::rejection::Rejection;
    use crate::view::{Rank, View};

    fn root(node: u64, nonce: u8) -> lms::Public {
        Recipe::new([nonce; 16], Height::H5)
            .make(&mint(node))
            .public()
    }

    fn introduce(node: u64, since: u64, nonce: u8) -> Introduction {
        Introduction::sign(
            &key(node),
            DOMAIN,
            NodeId::new(node),
            View::new(since),
            root(node, nonce),
        )
    }

    /// `node`'s leaves, holding its key from `since` made from `nonce`.
    fn leaves(node: u64, since: u64, nonce: u8) -> Leaves {
        let (_, recipe, secret) = forged(node, Forge::Fresh, nonce).into_parts();
        let mut leaves = Leaves::default();
        leaves.hold(View::new(since), recipe, secret);
        leaves
    }
    #[test]
    fn a_ballot_holds_for_its_signer_view_and_step_under_a_known_key() {
        let committee = committee();
        let node = NodeId::new(2);
        let leaves = leaves(2, 4, 1);
        let mut known = Introductions::default();
        known.decide(&introduce(2, 4, 1));
        let identity = key(2);
        let signer = Signer::new(&identity, &leaves, |since, public: &lms::Public| {
            known.introduces(node, since, public)
        });
        let ballot = signer.ballot(View::new(6), Deed::Notarize(Rank::TOP), b"vote");
        assert!(matches!(ballot, Ballot::Leaf { .. }), "{ballot:?}");
        let check = |signed: &Ballot, keys: &Introductions, at, message: &[u8]| {
            signed.check(&committee, keys, at, message)
        };
        let at = (node, View::new(6), Deed::Notarize(Rank::TOP));
        assert_eq!(check(&ballot, &known, at, b"vote"), Ok(()), "valid");
        let forged = Err(Rejection::Forged(node));
        assert_eq!(
            check(&ballot, &known, at, b"other"),
            forged,
            "another message"
        );
        assert_eq!(
            check(
                &ballot,
                &known,
                (node, View::new(7), Deed::Notarize(Rank::TOP)),
                b"vote"
            ),
            forged,
            "another view"
        );
        assert_eq!(
            check(
                &ballot,
                &known,
                (node, View::new(6), Deed::Propose),
                b"vote"
            ),
            forged,
            "another step"
        );
        assert_eq!(
            check(&ballot, &Introductions::default(), at, b"vote"),
            Err(Rejection::Unintroduced(node, View::new(4))),
            "unknown key"
        );
        assert_eq!(
            check(
                &ballot,
                &known,
                (NodeId::new(9), View::new(6), Deed::Notarize(Rank::TOP)),
                b"vote"
            ),
            Err(Rejection::Stranger(NodeId::new(9))),
            "a stranger"
        );
        assert_eq!(
            check(
                &ballot,
                &known,
                (NodeId::new(3), View::new(6), Deed::Notarize(Rank::TOP)),
                b"vote"
            ),
            Err(Rejection::Unintroduced(NodeId::new(3), View::new(4))),
            "another member"
        );
        // Another key heard of for the same view: either holds.
        let mut heard = known.clone();
        heard.hear(&introduce(2, 4, 2));
        assert_eq!(
            check(&ballot, &heard, at, b"vote"),
            Ok(()),
            "beside another"
        );
        let plain = key(2).ballot(View::new(6), Deed::Notarize(Rank::TOP), b"vote");
        assert_eq!(plain, Ballot::Identity(key(2).sign(b"vote")), "identity");
        assert_eq!(
            check(&plain, &Introductions::default(), at, b"vote"),
            Ok(()),
            "identity"
        );
        assert_eq!(plain.len(), 3309, "plain length");
        assert_eq!(ballot.len(), Height::H5.signature_len(), "leaf length");
        assert!(!ballot.is_empty(), "a signature");
        let empty = Ballot::Leaf {
            since: View::new(4),
            signature: Box::new([]),
        };
        assert!(empty.is_empty(), "no signature");
        assert_eq!(
            format!("{empty:?}"),
            "Leaf { since: View(4), len: 0 }",
            "debug"
        );
    }

    #[test]
    fn a_forge_makes_the_key_its_recipe_says() {
        let recipe = Recipe::new([1; 16], Height::H5);
        let fresh = Forge::Fresh.make(&mint(2), || Some(recipe));
        assert_eq!(fresh, Some(forged(2, Forge::Fresh, 1)), "a new key");
        assert_eq!(Forge::Fresh.make(&mint(2), || None), None, "no nonce");
        let again = Forge::Again(View::new(4), recipe);
        let made = again.make(&mint(2), || None);
        assert_eq!(made, Some(forged(2, again, 1)), "made again");
        assert_ne!(made, fresh, "from another view");
        assert_ne!(fresh, Some(forged(2, Forge::Fresh, 2)), "another recipe");
        let (since, made_with, secret) = made.clone().unwrap().into_parts();
        assert_eq!((since, made_with), (Some(View::new(4)), recipe), "parts");
        assert_eq!(secret.public(), recipe.make(&mint(2)).public(), "its key");
        assert_eq!(
            format!("{:?}", made.unwrap()),
            format!("Forged {{ since: Some(View(4)), recipe: {recipe:?}, .. }}"),
            "debug hides the key"
        );
    }

    #[test]
    fn a_member_signs_with_its_identity_until_its_key_is_decided() {
        let node = NodeId::new(2);
        let leaves = leaves(2, 4, 1);
        let identity = |known: &Introductions, view| {
            matches!(
                Signer::new(&key(2), &leaves, |since, public: &lms::Public| {
                    known.introduces(node, since, public)
                })
                .ballot(View::new(view), Deed::Notarize(Rank::TOP), b"vote"),
                Ballot::Identity(_)
            )
        };
        assert!(identity(&Introductions::default(), 6), "not introduced");
        let mut other = Introductions::default();
        other.decide(&introduce(2, 4, 2));
        assert!(identity(&other, 6), "another key decided for the view");
        let mut known = Introductions::default();
        known.decide(&introduce(2, 4, 1));
        assert!(identity(&known, 3), "before the key");
        assert!(!identity(&known, 4), "from its first view");
        assert!(!identity(&known, 7), "its last view");
        assert!(identity(&known, 8), "past its leaves");
    }

    #[test]
    fn a_member_needs_a_key_when_half_its_views_are_left() {
        assert!(Leaves::default().short(View::new(1)), "none");
        // Four views a key of height 5: two of them half.
        let leaves = leaves(2, 4, 1);
        assert!(!leaves.short(View::new(5)), "three left");
        assert!(!leaves.short(View::new(6)), "two left");
        assert!(leaves.short(View::new(7)), "one left");
        assert_eq!(leaves.last(), Some(View::new(4)), "the newest");
        let mut cleared = leaves;
        cleared.clear();
        assert_eq!(cleared.last(), None, "cleared");
    }

    #[test]
    fn ballots_and_recipes_round_trip() {
        let leaves = leaves(2, 4, 1);
        let mut known = Introductions::default();
        known.decide(&introduce(2, 4, 1));
        let identity = key(2);
        let signer = Signer::new(&identity, &leaves, |since, public: &lms::Public| {
            known.introduces(NodeId::new(2), since, public)
        });
        for ballot in [
            signer.ballot(View::new(5), Deed::Propose, b"block"),
            key(2).ballot(View::new(5), Deed::Propose, b"block"),
        ] {
            let mut bytes = Vec::new();
            ballot.encode(&mut bytes).unwrap();
            assert_eq!(
                Ballot::decode(&mut Reader::new(&bytes)),
                Ok(ballot.clone()),
                "{ballot:?}"
            );
        }
        assert_eq!(
            Ballot::decode(&mut Reader::new(&[2])),
            Err(DecodeError::Tag(2)),
            "tag"
        );
        let recipe = Recipe::new([7; 16], Height::H20);
        let mut bytes = Vec::new();
        recipe.encode(&mut bytes).unwrap();
        assert_eq!(
            Recipe::decode(&mut Reader::new(&bytes)),
            Ok(recipe),
            "recipe"
        );
        *bytes.last_mut().unwrap() = 9;
        assert!(
            Recipe::decode(&mut Reader::new(&bytes)).is_err(),
            "an unknown height"
        );
        assert_eq!(recipe.height(), Height::H20, "height");
    }
}
