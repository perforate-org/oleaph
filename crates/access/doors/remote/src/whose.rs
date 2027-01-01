//! For whom a request asks, and by what it is known when it comes again.

use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_crypto::Principal;
use oleaph_driver::{Failure, Graph, Space};
use oleaph_storage::{Deadline, Delivery, MOST_AHEAD};

use crate::pass::{AHEAD, Who};

/// Someone who did not sign in, as a program says it for whom it asks.
const NOBODY: &str = "nobody";

/// How many bytes name a request that is made once: when it is over, and what
/// is drawn for it.
const ONCE: usize = 8 + 16;

/// The graph of `space`, as `who` asks for it: a program for `user`, if that
/// says one, and anybody else for themselves.
pub(crate) fn graph(space: Space, who: Who, user: Option<&str>) -> Result<Graph, Failure> {
    let graph = Graph::new(space);
    match (who, user) {
        (Who::Client, None) => Ok(graph),
        (Who::Client, Some(user)) => graph.for_user((user != NOBODY).then_some(user)),
        (Who::User(user, _), None) => Ok(graph.as_user(Some(user))),
        (Who::Nobody, None) => Ok(graph.as_user(None)),
        (Who::User(..) | Who::Nobody, Some(_)) => {
            Err(Failure::rejected(&"a user asks for themselves alone"))
        }
    }
}

/// How the request of `user` to `space` is known when it comes again, by the
/// bytes `once` that it goes by, at the moment `now`: a browser sends one again
/// whose connection it lost.
pub(crate) fn once(
    (user, space): (Principal, &str),
    once: &[u8],
    now: Deadline,
) -> Result<Delivery, Failure> {
    let once: &[u8; ONCE] = once.try_into().map_err(|_| DecodeError::Invalid)?;
    let until = Reader::new(once).read().map(Deadline::from_millis)?;
    // Whoever is late does not know whether it was made, nor does the shard.
    if until <= now || until > now.after(MOST_AHEAD).after(AHEAD) {
        let why = "the request is over: is the clock of the browser wrong?";
        return Err(Failure::rejected(&why));
    }
    let mut named = b"oleaph 2026-12 http user\0".to_vec();
    put_bytes(&mut named, user.as_bytes())?;
    put_bytes(&mut named, space.as_bytes())?;
    named.extend(once);
    Ok(Delivery::of(&named, until))
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use oleaph_crypto::Principal;
    use oleaph_storage::{Deadline, MOST_AHEAD};

    use super::{AHEAD, once};

    const NOW: Deadline = Deadline::from_millis(1_800_000_000_000);

    /// What a request goes by that is over at `until`, for which `drawn` was drawn.
    fn by(until: Deadline, drawn: u8) -> Vec<u8> {
        [&until.millis().to_le_bytes()[..], &[drawn; 16]].concat()
    }

    #[test]
    fn a_request_is_the_same_only_as_itself() {
        let [ann, bob] = ["ann", "bob"].map(Principal::of_user);
        let until = NOW.after(Duration::from_secs(60));
        let first = once((ann, "notes"), &by(until, 1), NOW).unwrap();
        assert_eq!(first.until(), until);
        assert_eq!(once((ann, "notes"), &by(until, 1), NOW), Ok(first));
        for (whose, named) in [
            ((bob, "notes"), by(until, 1)),
            ((ann, "games"), by(until, 1)),
            ((ann, "notes"), by(until, 2)),
            ((ann, "notes"), by(until.after(Duration::from_secs(1)), 1)),
        ] {
            assert_ne!(once(whose, &named, NOW).unwrap().id(), first.id());
        }
    }

    #[test]
    fn a_request_is_known_for_no_longer_than_one_that_is_signed() {
        let ann = Principal::of_user("ann");
        let at = |until| once((ann, "notes"), &by(until, 1), NOW).is_ok();
        let last = NOW.after(MOST_AHEAD).after(AHEAD);
        assert!(at(last) && !at(last.after(Duration::from_millis(1))));
        assert!(!at(NOW) && at(NOW.after(Duration::from_millis(1))));
        assert!(once((ann, "notes"), &[0; 23], NOW).is_err());
    }
}
