//! Whose a `WebSocket` is that an app's handler is told of.
//!
//! A node names the connections it keeps, and a handler learns of what
//! happens on one by a request with that name. When the client signs what it
//! says ([`SignedRequest`](super::signed::SignedRequest)), the name begins with the principal that does,
//! so no one else, not even a node, tells the handler of anything it said.

use super::Header;
use crate::command::install::Caller;
use oleaph_crypto::Principal;

/// The header that names a connection to the handler, the same in each
/// request about it.
pub const CONNECTION_ID: &str = "connection-id";

/// The header that counts what a caller who signs says on a connection, from
/// `0` for its opening: the same words said twice are two messages.
pub const CONNECTION_MESSAGE: &str = "connection-message";

/// The body of the event that a connection ended without a close, which no
/// client is there to sign.
const DISCONNECTED: &[u8] = b"DISCONNECT\r\n";

/// What parts the owner of a connection from the rest of its name: no
/// principal's text holds one.
const OWNED: char = '.';

/// The name of the connection of `owner` that it tells from its others by
/// `nonce`: `<principal>.<nonce in hex>`.
#[must_use]
pub fn connection_of(owner: Principal, nonce: u128) -> String {
    format!("{owner}{OWNED}{nonce:032x}")
}

/// Whose the connection called `name` is, if the name says.
fn owner(name: &[u8]) -> Option<Principal> {
    let (owner, _) = std::str::from_utf8(name).ok()?.split_once(OWNED)?;
    owner.parse().ok()
}

/// Whether `caller` may tell an app's handler of the connection that
/// `headers` name, if they name one, that `body` happened on it.
pub(crate) fn tells(caller: &Caller, headers: &[Header], body: &[u8]) -> bool {
    body == DISCONNECTED
        || headers
            .iter()
            .filter(|(name, _)| name.eq_ignore_ascii_case(CONNECTION_ID))
            .filter_map(|(_, name)| owner(name))
            .all(|owner| *caller == Caller::Principal(owner))
}

#[cfg(test)]
mod tests {
    use super::{CONNECTION_ID, CONNECTION_MESSAGE, connection_of};
    use crate::{Call, Caller, Incoming, Method};
    use oleaph_crypto::Principal;

    fn principal(name: &[u8]) -> Principal {
        Principal::from_bytes(name).unwrap()
    }

    /// Whether `caller` may tell a handler of `body` with `headers`.
    fn told(caller: Caller, headers: &[(&str, &str)], body: &[u8]) -> bool {
        let headers = headers
            .iter()
            .map(|(name, value)| ((*name).into(), value.as_bytes().to_vec()))
            .collect();
        let incoming = Incoming::new(Method::Post, "/room", headers, body.to_vec());
        Call::web("chat".parse::<crate::AppName>().unwrap(), &incoming)
            .unwrap()
            .by(caller)
            .is_its_to_tell()
    }

    #[test]
    fn a_connection_is_named_for_its_owner() {
        let ann = principal(b"ann");
        let name = connection_of(ann, 7);
        assert_eq!(name, format!("{ann}.{:032x}", 7));
        assert_ne!(name, connection_of(ann, 8));
    }

    #[test]
    fn only_its_owner_speaks_on_a_connection_and_anyone_says_it_ended() {
        let (ann, bob) = (principal(b"ann"), principal(b"bob"));
        let name = connection_of(ann, 7);
        let others = connection_of(bob, 7);
        let said = b"TEXT 2\r\nhi\r\n";
        for header in [CONNECTION_ID, "Connection-Id"] {
            let named: &[(&str, &str)] = &[(header, &name)];
            assert!(told(Caller::Principal(ann), named, said));
            assert!(!told(Caller::Principal(bob), named, said));
            assert!(!told(Caller::Anonymous, named, said));
            assert!(told(Caller::Anonymous, named, b"DISCONNECT\r\n"));
            assert!(!told(
                Caller::Anonymous,
                named,
                b"DISCONNECT\r\nTEXT 2\r\nhi\r\n"
            ));
        }
        let twice = [(CONNECTION_ID, &*name), (CONNECTION_ID, &*others)];
        assert!(!told(Caller::Principal(ann), &twice, said), "bob's too");
    }

    #[test]
    fn a_connection_no_one_owns_is_anyone_s_to_tell_of() {
        for name in ["5d41402abc4b2a76b9719d911017c592", "a.b", ".", "\u{e9}"] {
            assert!(told(
                Caller::Anonymous,
                &[(CONNECTION_ID, name)],
                b"OPEN\r\n"
            ));
        }
        let ann = connection_of(principal(b"ann"), 7);
        let other: &[(&str, &str)] = &[(CONNECTION_MESSAGE, &ann)];
        assert!(told(Caller::Anonymous, other, b""), "another header");
        let call = Call::app("shop".parse().unwrap(), b"buy".to_vec(), vec![], vec![]);
        assert!(call.is_its_to_tell(), "no handler's");
    }
}
