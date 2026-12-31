//! Which keys a call on a shard reads, for a member to tell whether a guest
//! may.
//!
//! What a space that shares its shard holds is for those it admits, so a
//! member asks who calls before it answers a guest. What tells nothing of the
//! keys it answers to any guest of the shard: what became of a write whose id
//! the caller knows, say, or who sits in the committee.

use oleaph_storage::{Installed, Span};

use crate::remote::Call;

/// What a call tells of what a shard holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Tells {
    /// What it holds of these, which may be none.
    Of(Vec<Span>),
    /// What a guest never asks.
    Any,
}

impl Tells {
    /// What `call` tells whoever asks it.
    pub(super) fn of(call: &Call) -> Self {
        match call {
            Call::Certified(asked) => Self::of(asked),
            Call::Get { key, .. } => Self::Of(vec![Span::only(key)]),
            Call::Latest(keys) => Self::Of(keys.iter().map(|key| Span::only(key)).collect()),
            Call::Scan { window, .. } => Self::Of(vec![window.span().clone()]),
            Call::Listed(windows, _) => {
                Self::Of(windows.iter().map(|window| window.span().clone()).collect())
            }
            // Which versions of its apps a space keeps is for whoever may read
            // that; the rest of its apps is there for anyone to call, as an app
            // says itself what it tells whom. So is what the shard holds of a
            // body whose digest the caller knows.
            Call::Within(area, asked) if matches!(**asked, Call::Editions(_)) => {
                Self::Of(vec![Span::only(&Installed::key(area))])
            }
            Call::Query(query) if query.place().is_none() => Self::Any,
            // A guest hears of its own watches alone, of what it was told.
            Call::Live(live) if live.within().is_none() && live.place().is_none() => Self::Any,
            Call::Query(_)
            | Call::Live(_)
            | Call::Within(..)
            | Call::Readiness(_)
            | Call::Parting(_)
            | Call::Begin
            | Call::Submit(_)
            | Call::Status { .. }
            | Call::Watch { .. }
            | Call::Successions(_)
            | Call::Reshaped => Self::Of(Vec::new()),
            // A client of a space that shares its shard asks none of
            // these. Some read more keys than they name, and some have the
            // member work or sign for whoever asks.
            Call::Txn(..)
            | Call::Deliver(..)
            | Call::Mails(..)
            | Call::Grounded(..)
            | Call::LatestRange(_)
            | Call::LatestRanking(_)
            | Call::LatestIndexing(_)
            | Call::LatestSlice(..)
            | Call::LatestGraph(_)
            | Call::AsOf(_)
            | Call::Moving(_)
            | Call::History(_)
            | Call::Fate(_)
            | Call::Locked(_)
            | Call::Await { .. }
            | Call::Propose(_)
            | Call::Parcel { .. }
            | Call::Search(_)
            | Call::Words(_)
            | Call::Route(_)
            | Call::Procedures
            | Call::Face(_)
            | Call::Editions(_)
            | Call::Rollout(_)
            | Call::Publish(_)
            | Call::Run(_)
            | Call::Rehearse(_)
            | Call::Share(_)
            | Call::Digests(_)
            | Call::Accept { .. }
            | Call::Witness { .. } => Self::Any,
        }
    }

    /// The keys a guest may ask of, if the call is one that a guest asks: each
    /// once, so that the answer is no longer than what the shard holds.
    pub(super) fn spans(self) -> Option<Vec<Span>> {
        let Self::Of(mut spans) = self else {
            return None;
        };
        spans.sort_unstable_by(|one, other| one.start().cmp(other.start()));
        let mut next = spans.iter().skip(1);
        let is_apart = spans
            .iter()
            .all(|span| next.next().is_none_or(|next| !span.overlaps(next)));
        is_apart.then_some(spans)
    }
}

#[cfg(test)]
mod tests {
    use oleaph_storage::{Access, Deadline, End, Limit, Order, Prefix, Span, Version, Window};

    use super::{Call, Tells};
    use crate::remote::Query;

    const AT: Version = Version::ZERO;

    #[test]
    fn a_read_tells_of_the_keys_it_names() {
        let of = |keys: &[&[u8]]| Tells::Of(keys.iter().map(|key| Span::only(key)).collect());
        let get = Call::Get {
            at: AT,
            key: b"a".to_vec(),
        };
        assert_eq!(Tells::of(&get), of(&[b"a"]));
        let latest = Call::Latest(vec![b"a".to_vec(), b"b".to_vec()]);
        assert_eq!(Tells::of(&latest), of(&[b"a", b"b"]));
        assert_eq!(
            Tells::of(&Call::Certified(Box::new(latest))),
            of(&[b"a", b"b"])
        );
        let span = Span::new("a", End::Before(b"c".to_vec())).unwrap();
        let window = Window::new(span.clone(), Order::Ascending, Limit::entries(9));
        let window_read = Call::Scan {
            at: AT,
            window: window.clone(),
        };
        assert_eq!(Tells::of(&window_read), Tells::Of(vec![span.clone()]));
        let whole = Window::from(Span::FULL);
        let listed = Call::Listed(vec![window, whole], Deadline::from_millis(0));
        assert_eq!(Tells::of(&listed), Tells::Of(vec![span, Span::FULL]));
    }

    #[test]
    fn only_an_app_of_a_space_is_asked_by_a_guest() {
        let call = crate::fixture::call("get", &["a"]).with_access(Access::Read);
        let own = Query::new(AT, Deadline::ZERO, call).unwrap();
        let housed = own.clone().within(&Prefix::new(b"a")).unwrap();
        assert_eq!(Tells::of(&Call::Query(Box::new(own))), Tells::Any);
        let housed = Call::Query(Box::new(housed));
        assert_eq!(Tells::of(&housed), Tells::Of(Vec::new()));
    }

    #[test]
    fn what_became_of_a_write_tells_of_no_key_and_what_moves_a_shard_is_no_guests() {
        let status = Call::Status {
            ingress: [0; 32],
            expiry: 0,
        };
        for call in [Call::Begin, status, Call::Successions(0), Call::Reshaped] {
            assert_eq!(Tells::of(&call), Tells::Of(Vec::new()), "{call:?}");
        }
        for call in [Call::Digests(Span::FULL), Call::Procedures] {
            assert_eq!(Tells::of(&call), Tells::Any, "{call:?}");
        }
    }

    #[test]
    fn a_guest_asks_for_each_key_once_in_any_order() {
        let [a, b] = ["a", "b"].map(|key| Span::only(key.as_bytes()));
        let asks = |spans: &[&Span]| Tells::Of(spans.iter().copied().cloned().collect()).spans();
        assert_eq!(asks(&[]), Some(Vec::new()));
        assert_eq!(asks(&[&b, &a]), Some(vec![a.clone(), b.clone()]));
        assert_eq!(asks(&[&a, &b, &a]), None, "one of them twice");
        assert_eq!(asks(&[&b, &Span::FULL]), None, "one of them within another");
        assert_eq!(Tells::Any.spans(), None);
    }
}
