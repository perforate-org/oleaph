//! How far a replica pledges that its ledger is past a moment.

use super::*;

/// How far `pledging` came, polled once.
fn pledged(
    pledging: &mut Pin<Box<dyn Future<Output = Result<Deadline>> + '_>>,
) -> Option<Deadline> {
    let mut context = Context::from_waker(noop_waker_ref());
    match pledging.as_mut().poll(&mut context) {
        Poll::Ready(closed) => Some(closed.unwrap()),
        Poll::Pending => None,
    }
}

#[test]
fn a_replica_pledges_once_its_ledger_is_past_the_moment() {
    for when in When::EACH {
        let cluster = Cluster::when(PLAIN, when);
        let to = |millis: u64| {
            cluster
                .net
                .clock
                .store(millis.saturating_mul(1_000_000), Ordering::Relaxed);
        };
        let (replica, moment) = (cluster.replica(1), Deadline::from_millis(5));
        to(5);
        let mut pledging: Pin<Box<dyn Future<Output = _>>> = Box::pin(replica.pledge(moment));
        assert_eq!(pledged(&mut pledging), None, "no height is past it");
        to(6);
        let closed = cluster.finish(pledging).unwrap();
        assert!(closed >= moment, "{closed:?}");
        let height = replica.height();
        assert!(height.get() > 0, "the committee made heights for it alone");
        let mut again: Pin<Box<dyn Future<Output = _>>> = Box::pin(replica.pledge(moment));
        assert_eq!(pledged(&mut again), Some(closed), "at once");
        drop(again);
        cluster.carry();
        let rested = replica.height();
        to(60);
        cluster.carry();
        assert_eq!(replica.height(), rested, "no more once nobody waits");
        // What commits from now on commits past it.
        cluster.run(2, put(1, "a", b"1"));
        let committed = replica.holding.read(|state| state.kv().now());
        assert!(committed > closed, "{committed:?} is past {closed:?}");
    }
}

#[test]
fn a_replica_waits_for_no_moment_further_ahead_than_clocks_differ() {
    let cluster = Cluster::new();
    let replica = cluster.replica(1);
    let clock = &cluster.net.clock;
    clock.store(5_000_000, Ordering::Relaxed);
    let first = |millis: u64| {
        let mut pledging: Pin<Box<dyn Future<Output = _>>> =
            Box::pin(replica.pledge(Deadline::from_millis(millis)));
        pledged(&mut pledging)
    };
    let start = Deadline::ZERO;
    assert_eq!(first(2_006), Some(start), "too far to wait for");
    assert_eq!(cluster.net.flights.lock().len(), 0, "it does nothing");
    assert_eq!(first(2_005), None, "as far as clocks differ");
}

#[test]
fn a_replica_moves_the_clock_on_only_up_to_the_moment_awaited() {
    let cluster = Cluster::new();
    let mut inner = cluster.replica(1).inner.lock();
    let closed = inner.member.closed();
    inner.awaited = Some(closed.next());
    assert!(inner.lags(), "a moment past where it is");
    inner.awaited = Some(closed);
    assert!(!inner.lags(), "it came as far as asked");
    assert_eq!(inner.awaited, None, "nobody waits any more");
    drop(inner);
}

#[test]
fn a_replica_that_makes_no_blocks_pledges_no_further_than_it_is() {
    let cluster = Cluster::new();
    let replica = cluster.replica(1);
    replica.halt(&mut replica.inner.lock(), &full());
    let mut pledging: Pin<Box<dyn Future<Output = _>>> =
        Box::pin(replica.pledge(Deadline::ZERO.next()));
    assert_eq!(pledged(&mut pledging), Some(Deadline::ZERO));
}

#[test]
fn a_shard_at_rest_says_what_it_holds_anew_for_whoever_asks() {
    for when in When::EACH {
        let cluster = Cluster::when(PLAIN, when);
        cluster.run(2, put(1, "a", b"1"));
        cluster.carry();
        let (replica, windows) = (cluster.replica(1), [Span::FULL.into()]);
        let said = || replica.attested(Weight::Quorum).unwrap().time().moment();
        let (height, moment) = (replica.height(), said().after(Duration::from_millis(5)));
        let mut context = Context::from_waker(noop_waker_ref());
        let mut as_it_is = Box::pin(replica.listed_since(&windows, said()));
        let listed = as_it_is.as_mut().poll(&mut context);
        assert_eq!(listed, Poll::Ready(replica.listed(&windows)), "at once");
        assert_eq!(replica.height(), height, "for no height");
        let anew = async { Ok(replica.listed_since(&windows, moment).await) };
        cluster.net.clock.store(
            moment.after(Duration::from_millis(1)).nanos(),
            Ordering::Relaxed,
        );
        assert!(cluster.finish(anew).unwrap().is_some());
        assert!(said() >= moment, "it said so since");
        assert!(replica.height() > height);
    }
}
