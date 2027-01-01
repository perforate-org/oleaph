//! Which calls wrote when a leader last tried them as reads.
//!
//! A leader runs a call on its newest values first, and answers it as a
//! read when it writes nothing there. A call that writes is run twice
//! so, once to try and once as the log applies it, and the try holds
//! the replica's state while it runs. So a call of a script that wrote
//! when tried is proposed at once the next [`SKIPS`] times, and tried
//! again after: a script whose calls mostly write runs about once each,
//! and one that stops writing is soon answered as a read again.

use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};

use oleaph_storage::{Access, Call, Callee, Target};

/// How many calls of a script that wrote are proposed without a try.
const SKIPS: u8 = 15;

/// How many scripts it remembers before it forgets them all.
const KEPT: usize = 4096;

/// What a script, and the function of it a call names, is known by. The calls
/// of an app's handler that may only read are known apart from the others: a
/// `POST` says nothing of whether a `GET` writes.
type Script = (Target, Callee, Access);

fn script(call: &Call) -> Script {
    (call.target().clone(), call.callee().clone(), call.access())
}

/// The scripts that wrote when last tried, and how many of their calls
/// are yet to be proposed without a try.
#[derive(Debug, Default)]
pub(in crate::remote::answering) struct Writers(Mutex<HashMap<Script, u8>>);

impl Writers {
    /// Whether to try `call` as a read: not when its script wrote when
    /// last tried, until [`SKIPS`] of its calls went untried.
    pub(in crate::remote::answering) fn tries(&self, call: &Call) -> bool {
        let script = script(call);
        let mut writers = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(left) = writers.get_mut(&script) else {
            return true;
        };
        let Some(fewer) = left.checked_sub(1) else {
            let _tried = writers.remove(&script);
            return true;
        };
        *left = fewer;
        drop(writers);
        false
    }

    /// Notes that `call` wrote when tried.
    pub(in crate::remote::answering) fn wrote(&self, call: &Call) {
        let script = script(call);
        let mut writers = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if writers.len() >= KEPT {
            writers.clear();
        }
        let _before = writers.insert(script, SKIPS);
    }
}

#[cfg(test)]
mod tests {
    use oleaph_storage::{Access, AppName, Call, Digest, Incoming, Method};

    use super::{SKIPS, Writers};

    fn call(byte: u8) -> Call {
        Call::new(Digest::new([byte; 20]), Vec::new(), Vec::new())
    }

    #[test]
    fn a_script_that_wrote_is_tried_again_after_its_skips() {
        let writers = Writers::default();
        assert!(writers.tries(&call(1)), "never tried");
        writers.wrote(&call(1));
        for _ in 0..SKIPS {
            assert!(!writers.tries(&call(1)));
        }
        assert!(writers.tries(&call(1)), "tried again");
        assert!(writers.tries(&call(1)), "and forgotten until it writes");
        assert!(writers.tries(&call(2)), "another script is tried");
    }

    #[test]
    fn a_handler_that_wrote_for_one_request_is_tried_for_one_that_only_reads() {
        let writers = Writers::default();
        let asks = |method| {
            let incoming = Incoming::new(method, "/", Vec::new(), Vec::new());
            Call::web("shop".parse::<AppName>().unwrap(), &incoming).unwrap()
        };
        let (post, get) = (asks(Method::Post), asks(Method::Get));
        assert_eq!(get.access(), Access::Read);
        writers.wrote(&post);
        assert!(writers.tries(&get));
        assert!(!writers.tries(&post));
    }

    #[test]
    fn a_function_is_known_apart_from_its_library() {
        let writers = Writers::default();
        let digest = Digest::new([3; 20]);
        writers.wrote(&Call::function(
            digest,
            b"f".to_vec(),
            Vec::new(),
            Vec::new(),
        ));
        assert!(writers.tries(&Call::new(digest, Vec::new(), Vec::new())));
        assert!(writers.tries(&Call::function(
            digest,
            b"g".to_vec(),
            Vec::new(),
            Vec::new()
        )));
        assert!(!writers.tries(&Call::function(
            digest,
            b"f".to_vec(),
            Vec::new(),
            Vec::new()
        )));
    }

    #[test]
    fn it_forgets_them_all_when_full() {
        let writers = Writers::default();
        for byte in 0..=255 {
            for other in 0..16_u8 {
                let mut bytes = [byte; 20];
                bytes[0] = other;
                writers.wrote(&Call::new(Digest::new(bytes), Vec::new(), Vec::new()));
            }
        }
        assert_eq!(writers.0.lock().unwrap().len(), super::KEPT);
        writers.wrote(&call(1));
        assert_eq!(writers.0.lock().unwrap().len(), 1, "forgot the rest");
    }
}
