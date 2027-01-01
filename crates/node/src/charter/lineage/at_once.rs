//! Many replicas started at once, so that a node that lost power has not the
//! more to wait the more shards it holds.

use std::num::NonZeroUsize;
use std::thread;

use parking_lot::Mutex;
use tokio::runtime::Handle;

/// What `work` makes of each of `many`, in their order, on as many threads as
/// there are processors, each of them on the runtime that this one is on.
pub(super) fn at_once<T: Send, R: Send>(many: Vec<T>, work: impl Fn(T) -> R + Sync) -> Vec<R> {
    let runtime = Handle::try_current().ok();
    let others = thread::available_parallelism().map_or(0, NonZeroUsize::get);
    let others = others.min(many.len()).saturating_sub(1);
    let left = Mutex::new(many.into_iter().enumerate());
    let done = Mutex::new(Vec::new());
    let take = || {
        let _entered = runtime.as_ref().map(Handle::enter);
        loop {
            let next = left.lock().next();
            let Some((at, one)) = next else { break };
            let made = work(one);
            done.lock().push((at, made));
        }
    };
    thread::scope(|scope| {
        for _ in 0..others {
            // This thread does what no other can be had for.
            let _worker = thread::Builder::new()
                .name("oleaph-start".to_owned())
                .spawn_scoped(scope, take);
        }
        take();
    });
    let mut done = done.into_inner();
    done.sort_unstable_by_key(|(at, _)| *at);
    done.into_iter().map(|(_, made)| made).collect()
}

#[cfg(test)]
mod tests {
    use std::sync::Barrier;
    use std::thread;

    use super::at_once;

    #[test]
    fn what_comes_of_many_is_in_their_order() {
        let many: Vec<u64> = (0..100).collect();
        let doubled = at_once(many, |one| one * 2);
        assert_eq!(doubled, (0..100).map(|one| one * 2).collect::<Vec<_>>());
        assert_eq!(at_once(Vec::<u64>::new(), |one| one), Vec::<u64>::new());
    }

    /// Each waits for the others, which one thread alone would do for good.
    #[test]
    fn as_many_run_at_once_as_there_are_processors() {
        let processors = thread::available_parallelism().unwrap().get();
        let met = Barrier::new(processors);
        let led = at_once(vec![(); processors], |()| met.wait().is_leader());
        assert_eq!(led.iter().filter(|led| **led).count(), 1);
    }

    #[tokio::test]
    async fn each_may_start_tasks() {
        let tasks = at_once(vec![1, 2, 3], |one| tokio::spawn(async move { one }));
        for (task, one) in tasks.into_iter().zip(1..) {
            assert_eq!(task.await.unwrap(), one);
        }
    }
}
