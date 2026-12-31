//! Reads of keys that lie on one shard.

use oleaph_shard::ShardId;
use oleaph_storage::{KeyValue, Span, Version, Window};

use crate::remote::{Call, Reply};
use crate::shards::{Error, Shards};

/// The entries of a span, all of them.
pub(super) type Entries = (Span, Vec<KeyValue>);

/// The entries `window` asks for, all of it on `shard`, as of the version
/// `at`, with the span they are all the entries of: `None` when it asks
/// for none.
pub(super) async fn entries_at(
    shards: &impl Shards,
    (shard, at): (ShardId, Version),
    window: Window,
) -> Result<Option<Entries>, Error> {
    let scan = Call::Scan {
        at,
        window: window.clone(),
    };
    match shards.call(shard, scan).await {
        Some(Reply::Entries(found)) => Ok(window.covered(&found).map(|span| (span, found))),
        Some(other) => Err(Error::of(other)),
        None => Err(Error::Unanswered),
    }
}

/// A key, and the value it holds.
pub(super) type Valued = (Vec<u8>, Option<Vec<u8>>);

/// `key` and what `shard` holds under it as of `at`.
pub(super) async fn value_at(
    shards: &impl Shards,
    (shard, at): (ShardId, Version),
    key: Vec<u8>,
) -> Result<Valued, Error> {
    let get = Call::Get {
        at,
        key: key.clone(),
    };
    match shards.call(shard, get).await {
        Some(Reply::Value(value)) => Ok((key, value)),
        Some(other) => Err(Error::of(other)),
        None => Err(Error::Unanswered),
    }
}

#[cfg(test)]
mod tests {
    use std::future::pending;
    use std::time::Duration;

    use futures_util::FutureExt as _;
    use oleaph_codec::Order;
    use oleaph_meta::Assurance;
    use oleaph_shard::{Epoch, Shard, ShardId, SpaceId};
    use oleaph_storage::{Deadline, End, KeyValue, Limit, Quota, Span, TxnId, Version, Window};
    use parking_lot::Mutex;

    use crate::across::Coordinator;
    use crate::remote::{Call, Reply};
    use crate::shards::{Error, Shards};

    /// What the client knows of the shards.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum Knows {
        /// Which keys each holds.
        Keys,
        /// Which holds a key.
        Holder,
    }

    /// When a shard answers a transaction that begins there.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum Begins {
        /// At once.
        Now,
        /// Later than any test waits.
        Slowly,
    }

    /// The keys `a` to `l`, four on each of three shards, and one shard with
    /// none after them.
    struct Strip {
        knows: Knows,
        assurance: Assurance,
        begins: Begins,
        /// The shard and the start of each scan.
        scans: Mutex<Vec<(u64, Vec<u8>)>>,
        /// Every other call.
        calls: Mutex<Vec<(u64, Call)>>,
    }

    fn span(start: &str, end: &str) -> Span {
        Span::new(start, End::Before(end.into())).unwrap()
    }

    fn entry(key: u8) -> KeyValue {
        (vec![key], vec![key])
    }

    impl Strip {
        const fn new(knows: Knows) -> Self {
            Self {
                knows,
                assurance: Assurance::Cft,
                begins: Begins::Now,
                scans: Mutex::new(Vec::new()),
                calls: Mutex::new(Vec::new()),
            }
        }

        fn shard(id: ShardId) -> Shard {
            let held = match id.get() {
                1 => Span::new("", End::Before(b"e".to_vec())).unwrap(),
                2 => span("e", "i"),
                3 => span("i", "m"),
                _ => Span::new("m", End::Unbounded).unwrap(),
            };
            Shard::new(SpaceId::DEFAULT, id, held, Epoch::new(1))
        }

        /// [`Self::other`], once the shard begins.
        async fn another(&self, id: ShardId, call: Call) -> Option<Reply> {
            let slowly = self.begins == Begins::Slowly && call == Call::Begin;
            let reply = self.other(id, call);
            if slowly {
                pending::<()>().await;
            }
            reply
        }

        /// How `id` answers a `call` that is no scan: each key holds itself.
        fn other(&self, id: ShardId, call: Call) -> Option<Reply> {
            self.calls.lock().push((id.get(), call.clone()));
            let (shard, at) = (Self::shard(id), Version::new(1));
            if let Call::Latest(keys, _) = call {
                let values = keys.into_iter().map(Some).collect();
                Some(Reply::Values(at, values))
            } else if let Call::Get { key, .. } = call {
                Some(Reply::Value(Some(key)))
            } else {
                (call == Call::Begin).then_some(Reply::Begun { shard, at })
            }
        }
    }

    impl Shards for Strip {
        fn locate(&self, _space: SpaceId, key: &[u8]) -> Option<ShardId> {
            let ids = [1, 2, 3, 4].map(ShardId::new);
            ids.into_iter()
                .find(|id| Self::shard(*id).keys().contains(key))
        }

        fn located(&self, space: SpaceId, key: &[u8]) -> Option<Shard> {
            let id = self
                .locate(space, key)
                .filter(|_| self.knows == Knows::Keys)?;
            Some(Self::shard(id))
        }

        fn assurance(&self, _space: SpaceId) -> Option<Assurance> {
            Some(self.assurance)
        }

        async fn refresh(&self) -> Vec<Shard> {
            Vec::new()
        }

        async fn call(&self, shard: ShardId, call: Call) -> Option<Reply> {
            let held = Self::shard(shard);
            let Call::Scan { window, .. } = call else {
                return self.another(shard, call).await;
            };
            let asked = window.span();
            let start = asked.start().to_vec();
            self.scans.lock().push((shard.get(), start));
            let mut keys: Vec<_> = (b'a'..=b'l').collect();
            keys.retain(|key| held.keys().contains(&[*key]) && asked.contains(&[*key]));
            if window.order() == Order::Descending {
                keys.reverse();
            }
            let mut found: Vec<_> = keys.into_iter().map(entry).collect();
            found.truncate(window.full(&found).unwrap_or(found.len()));
            Some(Reply::Entries(found))
        }

        fn now(&self) -> Deadline {
            Deadline::from_millis(0)
        }

        async fn pause(&self, _length: Duration) {}

        fn next_txn(&self) -> TxnId {
            TxnId::new(1)
        }
    }

    #[test]
    fn a_window_is_read_from_its_first_piece_and_no_further_than_it_asks() {
        let of = |order, most| Window::new(span("b", "k"), order, Limit::entries(most));
        let entries = |keys: &[u8]| keys.iter().copied().map(entry).collect::<Vec<_>>();
        let up = |key: &str| span(key, "c\0");
        for knows in [Knows::Keys, Knows::Holder] {
            for (window, found, asked) in [
                (
                    of(Order::Ascending, 2),
                    (up("b"), entries(b"bc")),
                    (1, b"b"),
                ),
                (
                    of(Order::Ascending, 9),
                    (span("b", "e"), entries(b"bcd")),
                    (1, b"b"),
                ),
                (
                    of(Order::Descending, 1),
                    (span("j", "k"), entries(b"j")),
                    (3, b"i"),
                ),
                (
                    of(Order::Descending, 9),
                    (span("i", "k"), entries(b"ij")),
                    (3, b"i"),
                ),
            ] {
                let shards = Strip::new(knows);
                let mut txn = Coordinator::new(&shards).begin(SpaceId::DEFAULT);
                let reading = txn.scan_each(SpaceId::DEFAULT, vec![window.clone()]);
                let found_now = reading.now_or_never().unwrap();
                assert_eq!(found_now.unwrap(), [found], "{window:?}");
                let (shard, start) = asked;
                assert_eq!(*shards.scans.lock(), [(shard, start.to_vec())]);
            }
        }
    }

    #[test]
    fn a_window_without_a_limit_is_read_from_all_shards() {
        let entries = |keys: &[u8]| keys.iter().copied().map(entry).collect::<Vec<_>>();
        for knows in [Knows::Keys, Knows::Holder] {
            let shards = Strip::new(knows);
            let mut txn = Coordinator::new(&shards).begin(SpaceId::DEFAULT);
            let window = Window::new(span("d", "j"), Order::Descending, Limit::NONE);
            let reading = txn.scan_each(SpaceId::DEFAULT, vec![window]);
            let told = reading.now_or_never().unwrap().unwrap();
            let wanted = [
                (span("d", "e"), entries(b"d")),
                (span("e", "i"), entries(b"efgh")),
                (span("i", "j"), entries(b"i")),
            ];
            assert_eq!(told, wanted, "{knows:?}");
        }
    }

    #[test]
    fn a_window_holds_what_the_transaction_wrote_and_no_more_than_was_read() {
        let shards = Strip::new(Knows::Keys);
        let mut txn = Coordinator::new(&shards).begin(SpaceId::DEFAULT);
        let reading = async {
            txn.delete(b"d").await?;
            txn.put(b"cc", "new").await?;
            txn.put(b"b", "new").await?;
            let window = Window::new(span("a", "e"), Order::Descending, Limit::entries(2));
            txn.scan_each(SpaceId::DEFAULT, vec![window]).await
        };
        let told: Result<_, Error> = reading.now_or_never().unwrap();
        let new = (b"cc".to_vec(), b"new".to_vec());
        assert_eq!(told, Ok(vec![(span("c", "e"), vec![entry(b'c'), new])]));
    }

    #[test]
    fn a_window_across_shards_is_read_in_its_order_up_to_its_limit() {
        for knows in [Knows::Keys, Knows::Holder] {
            for (order, most, wanted) in [
                (Order::Ascending, 7, b"cefghij".as_slice()),
                (Order::Ascending, u64::MAX, b"cefghijkl"),
                (Order::Descending, 7, b"lkjihgf"),
                (Order::Descending, u64::MAX, b"lkjihgfec"),
            ] {
                let shards = Strip::new(knows);
                let mut txn = Coordinator::new(&shards).begin(SpaceId::DEFAULT);
                let deleted = txn.delete(b"d").now_or_never();
                assert_eq!(deleted, Some(Ok(())));
                let window = Window::new(span("c", "z"), order, Limit::entries(most));
                let read = txn.window_in(SpaceId::DEFAULT, &window).now_or_never();
                let wanted: Vec<_> = wanted.iter().copied().map(entry).collect();
                assert_eq!(read, Some(Ok(wanted)), "{window:?}");
            }
        }
    }

    #[test]
    fn the_first_read_of_a_shard_is_one_round_trip() {
        let keys = |keys: &[&str]| keys.iter().map(|key| key.as_bytes().to_vec()).collect();
        let shards = Strip::new(Knows::Keys);
        let mut txn = Coordinator::new(&shards).begin(SpaceId::DEFAULT);
        let reading = async {
            txn.put(b"a", "new").await?;
            shards.calls.lock().clear();
            txn.get_many_in(SpaceId::DEFAULT, keys(&["j", "a", "f", "b", "e"]))
                .await
        };
        let read: Result<_, Error> = reading.now_or_never().unwrap();
        let wanted = ["j", "new", "f", "b", "e"].map(|value| Some(value.as_bytes().to_vec()));
        assert_eq!(read, Ok(wanted.to_vec()));
        let at = Version::new(1);
        let calls = [
            (2, Call::Latest(keys(&["f", "e"]), Quota::MOST)),
            (3, Call::Latest(keys(&["j"]), Quota::MOST)),
            (
                1,
                Call::Get {
                    at,
                    key: b"b".to_vec(),
                },
            ),
        ];
        assert_eq!(*shards.calls.lock(), calls);
    }

    #[test]
    fn a_shard_whose_keys_or_leader_are_not_known_is_begun_first() {
        let led_by_none = Strip {
            assurance: Assurance::Bft,
            ..Strip::new(Knows::Keys)
        };
        for shards in [Strip::new(Knows::Holder), led_by_none] {
            let mut txn = Coordinator::new(&shards).begin(SpaceId::DEFAULT);
            let reading = txn.get_many_in(SpaceId::DEFAULT, vec![b"b".to_vec()]);
            let read = reading.now_or_never().unwrap();
            assert_eq!(read, Ok(vec![Some(b"b".to_vec())]));
            let at = Version::new(1);
            let get = Call::Get {
                at,
                key: b"b".to_vec(),
            };
            assert_eq!(*shards.calls.lock(), [(1, Call::Begin), (1, get)]);
        }
    }

    #[test]
    fn the_shards_of_a_window_without_a_limit_are_begun_at_once() {
        for (limit, begun) in [(Limit::NONE, vec![1, 2, 3]), (Limit::entries(1), vec![1])] {
            let shards = Strip {
                begins: Begins::Slowly,
                ..Strip::new(Knows::Keys)
            };
            let mut txn = Coordinator::new(&shards).begin(SpaceId::DEFAULT);
            let window = Window::new(span("b", "k"), Order::Ascending, limit);
            // As none answers, those that were asked were asked at once.
            let read = txn.window_in(SpaceId::DEFAULT, &window).now_or_never();
            assert_eq!(read, None, "{limit:?}");
            let calls = shards.calls.into_inner();
            let calls: Vec<_> = calls.iter().map(|(shard, _)| *shard).collect();
            assert_eq!(calls, begun, "{limit:?}");
        }
    }
}
