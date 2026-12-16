//! The ledger with the states it keeps and takes.

/// A ledger that takes the state another kept.
mod taken {
    use std::num::NonZeroU64;

    use oleaph_codec::Reader;
    use oleaph_shard::ShardState;
    use oleaph_storage::{Command, WriteBatch};

    use super::super::states::{decode, start};
    use super::super::{Ledger, Outline};
    use crate::checkpoint::{Height, Interval, Milestone};
    use crate::fixture::Tick;
    use crate::fixture::{ingress, order, vouchers};

    /// The command that writes `key`, as a block orders it.
    fn write(key: &str) -> Vec<u8> {
        let command = Command::Kv(WriteBatch::new().put(key, "1")).encode();
        let command = command.unwrap().payload().to_vec();
        order(&ingress(1, 0, command))
    }

    /// A ledger that keeps its state every other height, `heights`
    /// applied, with the state it kept at each checkpoint, framed.
    fn applied(heights: u8) -> (Ledger, Vec<(Milestone, Vec<u8>)>) {
        applied_from(heights, b"start")
    }

    /// As [`applied`], the consensus starting again at `start`.
    fn applied_from(heights: u8, start: &[u8]) -> (Ledger, Vec<(Milestone, Vec<u8>)>) {
        let every = Interval::new(NonZeroU64::new(2).unwrap());
        let mut ledger = Ledger::new(ShardState::default()).every(every);
        let mut kept = Vec::new();
        for height in 1..=heights {
            let commands = vec![write(&height.to_string())];
            let block = Tick::untimed(commands);
            let _settled = ledger.apply(&block, &vouchers());
            if !ledger.falls() {
                continue;
            }
            let snapshot = ledger
                .checkpoint_from(&crate::Annals::default(), start)
                .unwrap();
            kept.push((snapshot.milestone(), ledger.encoded_from(start)));
        }
        (ledger, kept)
    }

    #[test]
    fn a_ledger_moves_on_to_the_state_another_kept() {
        let (whole, kept) = applied(5);
        let (fourth, encoded) = kept[1].clone();
        assert_eq!(fourth.height(), Height::new(4));
        let (mut behind, _) = applied(1);
        let before = behind.attested();
        // Not one that is not the state named, nor one that reads as none.
        assert!(behind.leap(kept[0].0, &encoded).is_err(), "another state");
        assert!(behind.leap(fourth, b"garbage").is_err(), "none");
        assert_eq!(behind.attested(), before, "as it was");
        let snapshot = behind.leap(fourth, &encoded).unwrap();
        assert_eq!(snapshot.milestone(), fourth);
        assert_eq!(behind.height(), Height::new(4));
        // It goes on as the one that applied every height.
        let fifth = Tick::untimed(vec![write("5")]);
        let _settled = behind.apply(&fifth, &vouchers());
        assert_eq!(behind.attested(), whole.attested());
        assert_eq!(behind.outline(), whole.outline());
        // A state no further than its own it does not move to.
        let (mut ahead, _) = applied(4);
        assert!(ahead.leap(fourth, &encoded).is_err(), "no further");
        let (mut further, _) = applied(5);
        assert!(further.leap(fourth, &encoded).is_err(), "behind it");
    }

    #[test]
    fn an_outline_shows_the_state_kept_last_under_the_attested_root() {
        let (ledger, kept) = applied(5);
        let outline = ledger.outline();
        let summary = outline.state(ledger.attested()).unwrap();
        assert_eq!(summary.kept(), kept[1].0);
        let (other, _) = applied(3);
        assert!(outline.state(other.attested()).is_err(), "another root");
        let mut bytes = Vec::new();
        outline.encode(&mut bytes).unwrap();
        let mut reader = Reader::new(&bytes);
        assert_eq!(Outline::decode(&mut reader), Ok(outline));
        assert_eq!(reader.remaining(), 0);
        let short = &bytes[..bytes.len() - 1];
        assert!(Outline::decode(&mut Reader::new(short)).is_err());
    }

    #[test]
    fn a_state_holds_where_the_consensus_starts_again_under_its_root() {
        let (_, here) = applied_from(2, b"here");
        let (_, there) = applied_from(2, b"there");
        let (state, encoded) = &here[0];
        assert_eq!(start(encoded).unwrap(), b"here");
        assert!(decode(encoded).is_ok(), "the state reads back");
        assert_ne!(*state, there[0].0, "the root covers it");
        let (ledger, _) = applied(1);
        assert!(!ledger.falls(), "no checkpoint at one");
    }
}
