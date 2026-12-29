//! How a connection slows down when packets are lost.
//!
//! CUBIC takes every lost packet for a full path and sends a third less from
//! then on; it speeds up again only while more waits to be sent than it may
//! send. A member sends a block a round and waits: it hardly ever speeds up.
//! A few packets lost by chance then leave a connection that carries less
//! than its member makes, and its blocks come later and later. Here a loss
//! counts only once more than one part in fifty of what is sent is lost, the
//! share BBR bears too (draft-ietf-ccwg-bbr, `BBR.LossThresh`).

use std::any::Any;
use std::sync::Arc;
use std::time::Instant;

use quinn::congestion::{Controller, ControllerFactory, CubicConfig};
use quinn_proto::RttEstimator;

/// How many bytes are sent for each one that may be lost.
const SENT_FOR_ONE: u64 = 50;

/// How much sent counts at the least, however little may be under way: what
/// lets two packets be lost.
const LEAST: u64 = 2 * 1_500 * SENT_FOR_ONE;

/// Makes the [`Controller`] of each connection.
#[derive(Debug)]
pub(crate) struct Tolerant {
    cubic: Arc<CubicConfig>,
}

impl Tolerant {
    /// Connections that send up to `first` before they hear back.
    pub(crate) fn new(first: u64) -> Self {
        let mut cubic = CubicConfig::default();
        let _first = cubic.initial_window(first);
        Self {
            cubic: Arc::new(cubic),
        }
    }
}

impl ControllerFactory for Tolerant {
    fn build(self: Arc<Self>, now: Instant, current_mtu: u16) -> Box<dyn Controller> {
        let cubic = Arc::clone(&self.cubic).build(now, current_mtu);
        Box::new(Tolerating {
            spare: Spare::full(cubic.window()),
            cubic,
        })
    }
}

/// How much may be lost before it counts, as the bytes sent that allow it:
/// what is sent adds to it, what is lost takes from it, and it never holds
/// more than a window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Spare(u64);

impl Spare {
    /// The most it holds with a window of `window` bytes.
    fn full(window: u64) -> Self {
        Self(window.max(LEAST))
    }

    /// `bytes` more were sent, with a window of `window`.
    fn sent(self, bytes: u64, window: u64) -> Self {
        let Self(most) = Self::full(window);
        Self(self.0.saturating_add(bytes).min(most))
    }

    /// `bytes` were lost: what is left, unless that was too much.
    fn lost(self, bytes: u64) -> Option<Self> {
        self.0
            .checked_sub(bytes.saturating_mul(SENT_FOR_ONE))
            .map(Self)
    }
}

/// CUBIC that hears of losses only once they are more than chance.
struct Tolerating {
    cubic: Box<dyn Controller>,
    spare: Spare,
}

impl Controller for Tolerating {
    fn on_sent(&mut self, now: Instant, bytes: u64, last_packet_number: u64) {
        self.cubic.on_sent(now, bytes, last_packet_number);
        self.spare = self.spare.sent(bytes, self.cubic.window());
    }

    fn on_ack(
        &mut self,
        now: Instant,
        sent: Instant,
        bytes: u64,
        app_limited: bool,
        rtt: &RttEstimator,
    ) {
        self.cubic.on_ack(now, sent, bytes, app_limited, rtt);
    }

    fn on_congestion_event(
        &mut self,
        now: Instant,
        sent: Instant,
        is_persistent_congestion: bool,
        lost_bytes: u64,
    ) {
        // Nothing lost: a router marked the packet, as its queue grows.
        let chance = !is_persistent_congestion && lost_bytes > 0;
        if let Some(left) = self.spare.lost(lost_bytes).filter(|_| chance) {
            self.spare = left;
            return;
        }
        self.cubic
            .on_congestion_event(now, sent, is_persistent_congestion, lost_bytes);
        self.spare = Spare::full(self.cubic.window());
    }

    fn on_mtu_update(&mut self, new_mtu: u16) {
        self.cubic.on_mtu_update(new_mtu);
    }

    fn window(&self) -> u64 {
        self.cubic.window()
    }

    fn clone_box(&self) -> Box<dyn Controller> {
        Box::new(Self {
            cubic: self.cubic.clone_box(),
            spare: self.spare,
        })
    }

    fn initial_window(&self) -> u64 {
        self.cubic.initial_window()
    }

    fn into_any(self: Box<Self>) -> Box<dyn Any> {
        self
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    const WINDOW: u64 = 1_000_000;
    const PACKET: u64 = 1_000;

    fn made(window: u64, start: Instant) -> Box<dyn Controller> {
        Arc::new(Tolerant::new(window)).build(start, 1_200)
    }

    /// `bytes` of what was sent `at` milliseconds after `start` are lost.
    fn lose(to: &mut Box<dyn Controller>, start: Instant, at: u64, bytes: u64) {
        let sent = start.checked_add(Duration::from_millis(at)).unwrap();
        to.on_congestion_event(sent, sent, false, bytes);
    }

    #[tokio::test(start_paused = true)]
    async fn one_part_in_fifty_may_be_lost_and_no_more() {
        let start = tokio::time::Instant::now().into_std();
        let mut path = made(WINDOW, start);
        for _ in 0..20 {
            lose(&mut path, start, 1, PACKET);
        }
        assert_eq!(path.window(), WINDOW, "a fiftieth of a window");
        lose(&mut path, start, 2, PACKET);
        assert_eq!(path.window(), 700_000, "one more packet");
    }

    #[tokio::test(start_paused = true)]
    async fn what_is_sent_lets_more_be_lost() {
        let start = tokio::time::Instant::now().into_std();
        let mut path = made(WINDOW, start);
        for last in 0..100 {
            lose(&mut path, start, 3, 20 * PACKET);
            path.on_sent(start, WINDOW, last);
        }
        assert_eq!(path.window(), WINDOW, "a fiftieth, for long");
        path.on_sent(start, 100 * WINDOW, 100);
        lose(&mut path, start, 4, 21 * PACKET);
        assert!(path.window() < WINDOW, "what a window allows at once");
    }

    #[tokio::test(start_paused = true)]
    async fn a_small_window_bears_two_packets_too() {
        let start = tokio::time::Instant::now().into_std();
        let mut path = made(10 * PACKET, start);
        lose(&mut path, start, 5, 1_500);
        lose(&mut path, start, 6, 1_500);
        assert_eq!(path.window(), 10 * PACKET);
        lose(&mut path, start, 7, 1);
        assert_eq!(path.window(), 7 * PACKET);
    }

    #[tokio::test(start_paused = true)]
    async fn a_full_path_slows_it_down_at_once() {
        let start = tokio::time::Instant::now().into_std();
        let mut marked = made(WINDOW, start);
        marked.on_congestion_event(start, start, false, 0);
        assert_eq!(marked.window(), 700_000, "marked by a router");
        let mut dead = made(WINDOW, start);
        dead.on_congestion_event(start, start, true, 1);
        assert!(dead.window() < 10 * PACKET, "nothing comes for long");
    }

    #[tokio::test(start_paused = true)]
    async fn a_new_path_goes_on_with_what_was_learnt() {
        let start = tokio::time::Instant::now().into_std();
        let mut old = made(WINDOW, start);
        lose(&mut old, start, 8, 21 * PACKET);
        lose(&mut old, start, 9, 14 * PACKET);
        let mut new = old.clone_box();
        assert_eq!(new.window(), 700_000);
        assert_eq!(new.initial_window(), WINDOW);
        lose(&mut new, start, 10, 1);
        assert!(new.window() < 500_000, "what was spared is spent");
        assert!(new.into_any().is::<Tolerating>());
    }

    #[tokio::test(start_paused = true)]
    async fn larger_packets_widen_the_smallest_window() {
        let start = tokio::time::Instant::now().into_std();
        let mut path = made(10 * PACKET, start);
        path.on_mtu_update(9_000);
        assert_eq!(path.window(), 18_000);
    }
}
