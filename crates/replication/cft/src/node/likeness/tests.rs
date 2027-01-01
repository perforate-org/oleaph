use super::*;

fn node(id: u64) -> NodeId {
    NodeId::new(id)
}

fn members(voters: &[u64], learners: &[u64]) -> Members {
    let of = |ids: &[u64]| ids.iter().copied().map(node).collect();
    Members::new(of(voters), of(learners))
}

const fn at(index: u64) -> Index {
    Index::new(index)
}

const RIGHT: Footprint = Footprint::new(7);
const WRONG: Footprint = Footprint::new(8);

/// When the leader of [`asking`] asked.
const ASKED: Time = Time::from_millis(1_000);

/// What `leader`, the node 1 of `members`, asks at `now`, if it is time to.
fn asks(leader: &mut Comparing, members: &Members, now: Time) -> Vec<(NodeId, Likeness)> {
    if leader.is_due(now) {
        leader.asks(node(1), members.clone(), now)
    } else {
        Vec::new()
    }
}

/// The leader 1 of `members`, which asked them all of the index 5, where it
/// had `own`.
fn asking(members: &Members, own: Footprint) -> Comparing {
    let mut leader = Comparing::from(at(5), own);
    let asked = asks(&mut leader, members, ASKED);
    let others = members.everyone().into_iter().skip(1);
    let all: Vec<_> = others.map(|to| (to, Likeness::Asks(at(5)))).collect();
    assert_eq!(asked, all, "every other member");
    leader
}

/// What `leader` says once `from` told it of `footprint` at 5.
fn told(
    leader: &mut Comparing,
    (from, footprint): (u64, Footprint),
) -> Result<Vec<(NodeId, Likeness)>, Stopped> {
    let tells = Likeness::Tells(at(5), footprint);
    leader.hears((node(from), tells), node(1))
}

#[test]
fn whoever_is_unlike_a_majority_is_told() {
    let members = members(&[1, 2, 3], &[4]);
    let mut leader = asking(&members, RIGHT);
    assert!(told(&mut leader, (3, WRONG)).unwrap().is_empty());
    assert!(
        told(&mut leader, (4, WRONG)).unwrap().is_empty(),
        "a learner has no say"
    );
    assert!(leader.unlike().is_empty(), "not all have answered");
    let astray = Likeness::Astray(at(5), RIGHT);
    assert_eq!(
        told(&mut leader, (2, RIGHT)).unwrap(),
        vec![(node(3), astray), (node(4), astray)]
    );
    assert!(leader.unlike().is_empty(), "a majority is known");
}

#[test]
fn a_leader_unlike_a_majority_stops() {
    let members = members(&[1, 2, 3], &[]);
    let mut leader = asking(&members, WRONG);
    assert!(told(&mut leader, (2, RIGHT)).unwrap().is_empty());
    let stopped = told(&mut leader, (3, RIGHT));
    assert!(matches!(stopped, Err(Stopped::Astray(index)) if index == at(5)));
}

#[test]
fn where_none_is_a_majority_the_leader_says_who_differs() {
    let two = members(&[1, 2], &[]);
    let mut leader = asking(&two, RIGHT);
    assert!(told(&mut leader, (2, WRONG)).unwrap().is_empty());
    assert_eq!(*leader.unlike(), BTreeSet::from([node(2)]));
    leader.follows();
    assert!(leader.unlike().is_empty(), "only a leader knows");
}

#[test]
fn the_leader_no_longer_says_who_differed_once_they_are_alike() {
    let two = members(&[1, 2], &[]);
    let mut leader = asking(&two, RIGHT);
    assert!(told(&mut leader, (2, WRONG)).unwrap().is_empty());
    let _none = leader.applied(at(6), RIGHT);
    let later = ASKED.after(INTERVAL);
    assert_eq!(asks(&mut leader, &two, later).len(), 1, "asks again");
    assert_eq!(leader.unlike().len(), 1, "which is no answer yet");
    let tells = Likeness::Tells(at(6), RIGHT);
    let said = leader.hears((node(2), tells), node(1));
    assert!(said.unwrap().is_empty());
    assert!(leader.unlike().is_empty(), "they are alike now");
}

#[test]
fn a_leader_tells_who_differs_though_one_does_not_answer() {
    let members = members(&[1, 2, 3], &[]);
    let mut leader = asking(&members, RIGHT);
    assert!(told(&mut leader, (2, WRONG)).unwrap().is_empty());
    assert!(leader.unlike().is_empty());
    let _asked = asks(&mut leader, &members, ASKED.after(PATIENCE));
    assert_eq!(*leader.unlike(), BTreeSet::from([node(2)]));
}

#[test]
fn a_leader_asks_again_once_there_is_more_or_someone_did_not_answer() {
    let members = members(&[1, 2], &[]);
    let mut leader = asking(&members, RIGHT);
    let again = |by: &mut Comparing, after| {
        let asked = asks(by, &members, ASKED.after(after));
        !asked.is_empty()
    };
    assert!(!again(&mut leader, PATIENCE - 1), "it waits for the answer");
    assert!(again(&mut leader, PATIENCE), "which may be lost");

    leader = asking(&members, RIGHT);
    assert!(told(&mut leader, (2, RIGHT)).unwrap().is_empty());
    assert!(!again(&mut leader, PATIENCE), "nothing was applied since");
    let _none = leader.applied(at(6), RIGHT);
    assert!(!again(&mut leader, INTERVAL - 1), "not so soon");
    assert!(again(&mut leader, INTERVAL));
}

#[test]
fn an_answer_to_an_earlier_question_does_not_count() {
    let members = members(&[1, 2, 3], &[]);
    let mut leader = asking(&members, RIGHT);
    for index in [4, 6] {
        let tells = Likeness::Tells(at(index), WRONG);
        for from in [2, 3] {
            let said = leader.hears((node(from), tells), node(1));
            assert!(said.unwrap().is_empty());
        }
    }
    leader.follows();
    for from in [2, 3] {
        let said = told(&mut leader, (from, WRONG));
        assert!(said.unwrap().is_empty(), "it leads no more");
    }
}

#[test]
fn a_replica_answers_for_the_index_it_is_asked_of() {
    let mut replica = Comparing::from(at(4), WRONG);
    let asked = |of: &mut Comparing, index| {
        let asks = (node(1), Likeness::Asks(at(index)));
        of.hears(asks, node(2)).unwrap()
    };
    assert!(asked(&mut replica, 6).is_empty(), "it is not there yet");
    assert_eq!(asked(&mut replica, 4).len(), 1, "it is here, and owes that");
    assert_eq!(replica.applied(at(5), WRONG), None, "nor now");
    let tells = (node(1), Likeness::Tells(at(6), RIGHT));
    assert_eq!(replica.applied(at(6), RIGHT), Some(tells));
    assert_eq!(replica.applied(at(7), WRONG), None, "it answers once");
    assert_eq!(asked(&mut replica, 6), vec![tells], "it still knows");
    assert!(asked(&mut replica, 3).is_empty(), "it does not know");

    for index in 8..=70 {
        assert_eq!(replica.applied(at(index), RIGHT), None);
    }
    assert_eq!(asked(&mut replica, 7).len(), 1, "the 64th last");
    assert!(asked(&mut replica, 6).is_empty(), "it forgot");
}

#[test]
fn a_replica_told_that_it_is_astray_stops_if_it_finds_so_itself() {
    let mut replica = Comparing::from(at(5), WRONG);
    let mut hears = |index, footprint| {
        let astray = (node(1), Likeness::Astray(at(index), footprint));
        replica.hears(astray, node(3))
    };
    assert!(hears(5, WRONG).unwrap().is_empty(), "it had the same");
    assert!(
        hears(4, RIGHT).unwrap().is_empty(),
        "it took another's since"
    );
    let stopped = hears(5, RIGHT);
    assert!(matches!(stopped, Err(Stopped::Astray(index)) if index == at(5)));
}

#[test]
fn a_tag_of_something_else_is_none() {
    assert_eq!(Likeness::decode(&[35; 9]), Err(DecodeError::Tag(35)));
    let mut out = Vec::new();
    Likeness::Asks(at(1)).encode(&mut out);
    out.push(0);
    assert!(Likeness::decode(&out).is_err(), "more than one");
}
