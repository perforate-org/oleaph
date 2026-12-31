//! What a client believes of the mails that a committee's members show.

use futures_util::FutureExt as _;
use oleaph_storage::{Command, DaemonName, Install, OutcallId, Version};

use super::{Node, committee, ledger};
use crate::proved::fixture::{ATTESTED, certified, encoded, ledger_after};
use crate::remote::{MailPlace, Reply};

/// What one member keeps to itself, another tells: the client asks as many
/// at once as hold one that is honest.
//= docs/daemons.md#requests-from-a-bft-space
//# No single node of the `bft`
//# space is believed: a request counts only with its committee's proof.
#[test]
fn mails_are_shown_by_one_member_whatever_another_says() {
    let sent = [
        Command::Install(Install::App {
            app: crate::fixture::shop(),
            body: b"procedures".to_vec(),
        }),
        Command::Call(crate::fixture::call("mail", &["bot"])),
    ];
    let bot: DaemonName = "bot".parse().unwrap();
    let claim = oleaph_bft::Claim::Mails(bot.clone(), None);
    let shows = |kept| Node::Proves(encoded(&certified(&kept, &claim, ATTESTED)));
    let (none, one) = (ledger_after(ledger(), None), ledger_after(ledger(), sent));
    let client = committee(&[
        (1, shows(none)),
        (2, shows(one.clone())),
        (3, shows(one)),
        (4, Node::says(Reply::Uncertified)),
    ]);
    let mails = |after| {
        let shard = ledger().id();
        let mails = client.mails(shard, &bot, after).now_or_never().unwrap();
        let ids: Vec<MailPlace> = mails.into_iter().map(|(id, _)| id).collect();
        (ids, client.reach.calls())
    };
    let id = MailPlace::Outcall(OutcallId::new(Version::new(5), 0));
    assert_eq!(
        mails(None),
        (vec![id], vec![1, 2]),
        "whatever the first says"
    );
    assert_eq!(mails(None), (vec![id], vec![1, 2, 2]), "others in turn");
    let (past, _) = mails(Some(id));
    assert_eq!(past, [], "a proof of other mails");
    client.reach.behaviour.lock().clear();
    assert_eq!(mails(None).0, []);
}
