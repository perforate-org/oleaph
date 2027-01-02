//! Which keys a call on a shard reads, for a member to tell whether a guest
//! may.
//!
//! What a space that shares its shard holds is for those it admits, so a
//! member asks who calls before it answers a guest. What tells nothing of the
//! keys it answers to any guest of the shard: what became of a write whose id
//! the caller knows, say, or who sits in the committee.

use oleaph_storage::{Installed, Span};

use crate::remote::{Call, Publishing, Sought};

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
            Call::Get { key, .. } | Call::Stored(key) => Self::Of(vec![Span::only(key)]),
            Call::Latest(keys, _) => Self::Of(keys.iter().map(|key| Span::only(key)).collect()),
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
            // Who publishes them is, too. Those who know the number of one are told
            // how it stands: its jobs ask, and so does a node for them. What they
            // bring, the shard checks as it does what is signed.
            Call::Within(area, asked)
                if matches!(
                    **asked,
                    Call::Publish(Publishing::Publishers(None) | Publishing::History(_))
                ) =>
            {
                Self::Of(vec![Span::only(&Installed::publishers(area))])
            }
            // So is how far a new version of one is.
            Call::Within(area, asked) if matches!(**asked, Call::Rollout(_)) => {
                Self::Of(vec![Span::only(&Installed::rollouts(area))])
            }
            Call::Query(query) if query.place().is_none() => Self::Any,
            // A guest hears of its own watches alone, of what it was told.
            Call::Live(live) if live.within().is_none() && live.place().is_none() => Self::Any,
            Call::Query(_)
            | Call::Live(_)
            | Call::Within(..)
            | Call::Readiness(_)
            | Call::Parting(_)
            // Whoever asks what an app says of a word knows the word, and the
            // shard checks what it is told of one.
            | Call::Hearing(_)
            | Call::Begin
            | Call::Submit(_)
            | Call::Status { .. }
            | Call::Watch { .. }
            | Call::Successions(_)
            | Call::Reshaped => Self::Of(Vec::new()),
            // A daemon asks for what the apps of a space sent it.
            Call::Mails(sought @ Sought::Area(..)) => sought
                .window()
                .map_or(Self::Any, |window| Self::Of(vec![window.span().clone()])),
            // A client of a space that shares its shard asks none of
            // these. Some read more keys than they name, and some have the
            // member work or sign for whoever asks.
            Call::Txn(..)
            | Call::Deliver(..)
            | Call::Mails(_)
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
            | Call::Hold(_)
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
    use oleaph_jobs::PublisherId;
    use oleaph_storage::{
        Access, Chance, Deadline, End, Installed, Limit, Order, Prefix, Quota, Span, Version,
        Window,
    };
    use oleaph_watches::{Heard, Holder, Number, Reign};

    use super::{Call, Publishing, Tells};
    use crate::remote::{Heed, Live, Query, Read};

    const AT: Version = Version::ZERO;

    #[test]
    fn a_read_tells_of_the_keys_it_names() {
        let of = |keys: &[&[u8]]| Tells::Of(keys.iter().map(|key| Span::only(key)).collect());
        let get = Call::Get {
            at: AT,
            key: b"a".to_vec(),
        };
        assert_eq!(Tells::of(&get), of(&[b"a"]));
        assert_eq!(Tells::of(&Call::Stored(b"a".to_vec())), of(&[b"a"]));
        let latest = Call::Latest(vec![b"a".to_vec(), b"b".to_vec()], Quota::MOST);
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
    fn a_guest_is_told_of_changes_and_follows_apps_of_a_space_alone() {
        let live = |live| Tells::of(&Call::Live(Box::new(live)));
        let holder = Holder::new(7);
        let read = || {
            let call = crate::fixture::call("get", &["a"]).with_access(Access::Read);
            let read = Read::app((Deadline::ZERO, Chance::Missing), call).unwrap();
            Live::read(holder, Number::new(1), read)
        };
        assert_eq!(live(read()), Tells::Any, "of the whole shard");
        let housed = read().under(&Prefix::new(b"a")).unwrap();
        assert_eq!(live(housed), Tells::Of(Vec::new()));
        let heed = Heed::new((Reign::new(1), Heard::new(0)), Deadline::ZERO);
        assert_eq!(live(Live::heed(holder, heed)), Tells::Of(Vec::new()));
    }

    #[test]
    fn a_guest_learns_of_the_publishers_it_knows_the_numbers_of() {
        let area = Prefix::new(b"a");
        let tells = |asked| {
            let within = Call::Within(area.clone(), Box::new(Call::Publish(asked)));
            Tells::of(&within)
        };
        let app = || "till".parse().unwrap();
        let kept = Tells::Of(vec![Span::only(&Installed::publishers(&area))]);
        for asked in [Publishing::Publishers(None), Publishing::History(app())] {
            assert_eq!(tells(asked.clone()), kept, "{asked:?}");
            assert_eq!(Tells::of(&Call::Publish(asked)), Tells::Any);
        }
        let rollout = Call::Within(area.clone(), Box::new(Call::Rollout(app())));
        let steered = Tells::Of(vec![Span::only(&Installed::rollouts(&area))]);
        assert_eq!(Tells::of(&rollout), steered, "how far one is");
        let known = Publishing::Publishers(Some(PublisherId::new([1; 16])));
        let brought = Publishing::Delivery(b"a step".to_vec());
        for asked in [known, Publishing::Turn(app()), brought] {
            assert_eq!(tells(asked.clone()), Tells::Of(Vec::new()), "{asked:?}");
        }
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
