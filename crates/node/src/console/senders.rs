//! Who asks a node for more than most do, or fails to prove who it is.

use oleaph_doors::senders::{Act, Excess, Senders};

use crate::client::watch::rounded;

/// Those of `senders` who did something too often, a line for each: first
/// those who asked, then those who failed to prove who they are.
pub(super) fn list(senders: &Senders) -> String {
    let lines: Vec<String> = Act::ALL
        .into_iter()
        .flat_map(|act| senders.beyond(act).into_iter().map(move |it| line(act, it)))
        .collect();
    if lines.is_empty() {
        "(none)".to_owned()
    } else {
        lines.join("\n")
    }
}

/// How often one did `act` beyond its pace, and when.
fn line(act: Act, excess: Excess) -> String {
    let what = match act {
        Act::Request => "requests",
        Act::Failure | _ => "failures",
    };
    format!(
        "{} {} {what} too many, the first {} ago, the last {} ago",
        excess.network(),
        excess.times(),
        rounded(excess.first()),
        rounded(excess.last()),
    )
}

#[cfg(test)]
mod tests {
    use oleaph_doors::Network;
    use oleaph_doors::senders::{Act, Senders};

    use super::list;

    //= docs/protection.md#who-asks-too-often
    //# `senders` in the node's console lists who did, how many times and when.
    #[test]
    fn those_who_do_too_much_are_listed() {
        let senders = Senders::default();
        let network = |last| Network::of([203, 0, 113, last].into());
        senders.count(network(1), Act::Failure);
        assert_eq!(list(&senders), "(none)");
        let once_too_many = |last, act: Act| {
            let most = 0..act.pace().at_once() + 1_000;
            for _ in most.take_while(|_| senders.beyond(act).is_empty()) {
                senders.count(network(last), act);
            }
        };
        once_too_many(7, Act::Failure);
        once_too_many(8, Act::Request);
        assert_eq!(
            list(&senders),
            "203.0.113.8 1 requests too many, the first 0 s ago, the last 0 s ago\n\
             203.0.113.7 1 failures too many, the first 0 s ago, the last 0 s ago"
        );
    }
}
