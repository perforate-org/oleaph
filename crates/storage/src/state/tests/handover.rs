//! Which span on its way in a state expects.

use super::{KvState, Sure as _};
use crate::across::{Deadline, Primary, TxnId};
use crate::command::Command;
use crate::command::hand::{Hand, Passage};
use crate::outcome::{Abort, Outcome};
use crate::span::{NamespaceId, Span};
use crate::version::Version;

#[test]
fn a_span_expected_gives_way_to_another_once_its_deadline_passed() {
    let mut state = KvState::default();
    let mut version = 0;
    let mut open = |moment, id, deadline| {
        version += 1;
        let primary = Primary::new(NamespaceId::DEFAULT, "k");
        let passage = Passage::new(
            TxnId::new(id),
            primary,
            Deadline::from_millis(deadline),
            Span::FULL,
        );
        let open = Command::Hand(Hand::Open(passage));
        state
            .apply_at(Version::new(version), Deadline::from_millis(moment), open)
            .sure()
    };
    let expected = |outcome: &Outcome| !matches!(outcome, Outcome::Aborted(_));
    assert!(expected(&open(1, 1, 20)));
    let held = open(19, 2, 40);
    let by = TxnId::new(1);
    assert!(
        matches!(&held, Outcome::Aborted(Abort::Held { by: held, .. }) if *held == by),
        "{held:?}"
    );
    assert!(expected(&open(21, 2, 40)), "nobody carries the first now");
}
