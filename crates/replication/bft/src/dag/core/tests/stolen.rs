//! What more keys in the wrong hands than the consensus bears lead to.

use super::*;

/// Two members that went on to the next epoch are followed by a thief who
/// has the keys of the other two, one of whom lags. The consensus cannot tell:
/// the member keeps such blocks from it (`member/staying.rs`).
#[test]
fn a_member_that_lags_is_led_astray_with_keys_of_an_epoch_that_ended() {
    let start = |node| {
        let mut core = Core::new(config(node));
        let made = one(&core.handle(Event::Start));
        (core, made)
    };
    let (mut a, a1) = start(1);
    let (mut b, b1) = start(2);
    let (mut c, c1) = start(3);
    let (mut d, d1) = start(4);
    let slot = Slot::new(Round::new(1), Rank::TOP);
    let all = |core: &mut Core, blocks: &[&Block]| -> Vec<Block> {
        let told = blocks.iter().map(|block| (*block).clone());
        told.flat_map(|block| {
            core.handle(Event::Received(Box::new(block)))
                .made()
                .to_vec()
        })
        .collect()
    };
    // The block of member 1, which leads round 1, comes late to the others.
    let late = |core: &mut Core, blocks: &[&Block]| {
        let mut made = all(core, blocks);
        made.extend(core.handle(Event::Expired(Round::new(1))).made().to_vec());
        made.remove(0)
    };
    let b2 = late(&mut b, &[&c1, &d1]);
    let c2 = late(&mut c, &[&b1, &d1]);
    let d2 = late(&mut d, &[&b1, &c1]);
    let a2 = all(&mut a, &[&b1, &c1, &d1]).remove(0);
    // Member 3 is cut off here. The others go on without it.
    let mut sent = vec![a1.clone(), a2.clone(), b2, c2, d2];
    let mut truth = Vec::new();
    for round in 2..9 {
        for core in [&mut a, &mut b, &mut d] {
            let told = sent
                .clone()
                .into_iter()
                .map(|block| Event::Received(Box::new(block)));
            for event in told.chain([Event::Expired(Round::new(round))]) {
                let step = core.handle(event);
                sent.extend(step.made().to_vec());
                truth.push(step.decided().to_vec());
            }
        }
    }
    let truth = truth.concat();
    let of = |decided: &[(Slot, Decision)]| -> Vec<Decision> {
        let of = decided.iter().filter(|(of, _)| *of == slot);
        of.map(|(_, decision)| *decision).collect()
    };
    assert_eq!(of(&truth), [Decision::Skip; 3], "each of the others");
    // The thief votes for it, with the keys of members 3 and 4.
    let (mut thief3, _) = start(3);
    let (mut thief4, _) = start(4);
    let c2x = all(&mut thief3, &[&a1, &b1, &d1]).remove(0);
    let d2x = all(&mut thief4, &[&a1, &b1, &c1]).remove(0);
    let mut told = Vec::new();
    for block in [&a1, &a2, &c2x, &d2x] {
        let step = c.handle(Event::Received(Box::new(block.clone())));
        assert_eq!(step.unfit(), None);
        told.extend(step.decided().to_vec());
    }
    // Two members of one committee, both honest, decide one slot
    // differently.
    assert_eq!(of(&told), [Decision::Commit(a1.header().id())]);
}
