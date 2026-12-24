//! What a thief does with vote keys of an epoch that ended: of the first
//! committee, members 1 to 4, it holds those of 1 and 2. No more are left,
//! as the members that went on erased theirs: at most one is faulty, and
//! at most one was away when a quorum of three went on.

use super::*;

/// The members a thief would have the shard go on to.
const THIEVES: [u64; 4] = [21, 22, 23, 24];

/// How the first committee went on: to members 5 to 8.
fn real() -> Succession {
    let first = charter().vouchers().domain();
    succession(first, change(1, &[5, 6, 7, 8]), &[1, 2, 3])
}

/// Who `client` believes decides the global meta shard, once it asked.
fn followed(client: &Client<Members, Now>) -> Vec<u64> {
    client.follow_on().now_or_never().unwrap();
    let anchor = client.anchor(GLOBAL).unwrap();
    anchor.committee().into_iter().map(NodeId::get).collect()
}

/// A client from the charter, whose first two members tell `forged` and
/// the others `real`.
fn torn_between(forged: &Succession, real: &Succession) -> Client<Members, Now> {
    let told = [(1, forged), (2, forged), (3, real), (4, real)];
    let told = told.map(|(node, chain)| (NodeId::new(node), vec![chain.clone()]));
    client(Members {
        successions: told.into(),
        ..Members::default()
    })
}

#[test]
fn keys_left_of_the_first_committee_lead_no_new_client_to_another() {
    let first = charter().vouchers().domain();
    let forged = succession(first, change(1, &THIEVES), &[1, 2]);
    let client = torn_between(&forged, &real());
    assert_eq!(followed(&client), [5, 6, 7, 8], "how it went on");
}

#[test]
fn a_change_that_was_never_made_leads_nowhere_on_the_word_of_those_it_names() {
    // The first committee consented to it, and then made another: every
    // member it names has a key, and none of them began its epoch.
    let first = charter().vouchers().domain();
    let unmade = change(1, &[2, 9, 10, 11]);
    let after = charter().vouchers().after(&unmade).domain();
    for domain in [first, after] {
        let forged = succession(domain, unmade.clone(), &[2, 9, 10, 11]);
        let client = torn_between(&forged, &real());
        assert_eq!(followed(&client), [5, 6, 7, 8], "how it went on");
    }
}

#[test]
fn members_that_hide_a_change_keep_no_client_in_the_epoch_it_ended() {
    let first = charter().vouchers().domain();
    let hiding = || {
        let mut following = asking();
        for id in [1, 2] {
            let _led = following.take(NodeId::new(id), Some(sits(id, first, NOW)));
        }
        following
    };
    let checked = hiding().into_anchor().checked(NOW);
    assert_eq!(checked, None, "two are not enough");
    // Whoever else is asked either tells of the change or says nothing.
    let mut following = hiding();
    let told = Onward::new(vec![real()], None).encode().unwrap();
    let led = following.take(NodeId::new(3), Some(Reply::Successions(told)));
    assert_eq!(led, Led::On);
    let on = following.into_anchor();
    assert_eq!(on.committee(), [5, 6, 7, 8].map(NodeId::new).into());
}

#[test]
fn keys_left_of_an_epoch_certify_no_state_to_a_client() {
    // Two make a certificate, as one of them is correct while the epoch
    // lasts. The others are out of reach.
    let thieves = Members {
        registry: BTreeMap::from([(b"k".to_vec(), b"forged".to_vec())]),
        down: [3, 4].map(NodeId::new).into(),
        ..Members::default()
    };
    let client = client(thieves);
    assert_eq!(read_k(&client), None, "no quorum sits there");
    assert_eq!(client.find(&name("logs")).now_or_never(), Some(None));
}
