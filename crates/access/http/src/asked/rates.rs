//! How often each asked the apps for what their authors set limits on
//! ([`oleaph_rates`]), as this node saw it.
//!
//! It is counted in memory, so that a request that is turned away costs next to
//! nothing, and only for this node: the others count what comes to them.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use http_body_util::Full;
use hyper::body::Bytes;
use hyper::header::RETRY_AFTER;
use hyper::{Method, Response};
use oleaph_crypto::Principal;
use oleaph_doors::{Budgets, Moment, Network, Pace, Spent};
use oleaph_rates::{Each, Rule, Rules};
use oleaph_shard::SpaceId;
use oleaph_storage::AppName;
use parking_lot::Mutex;

use crate::answer::Answer;

/// Those whose budgets are kept at once, for all limits of all apps.
const MOST: usize = 256 << 10;
/// How long passes at least until those who rest are looked for again.
const SWEEPS: Duration = Duration::from_secs(60);
/// The same while there is room for nobody else.
const URGENT: Duration = Duration::from_secs(1);

/// Whom a limit counts for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Who {
    From(Network),
    Signed(Principal),
}

/// Why a request is not let through.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Refusal {
    /// Whoever asks did so too often.
    Often(Spent),
    /// Nobody knows how often they may.
    Unreadable,
}

impl Refusal {
    /// The response that says so, and when to ask again.
    pub(crate) fn into_response(self) -> Response<Full<Bytes>> {
        let spent = match self {
            Self::Often(spent) => spent,
            Self::Unreadable => return Answer::unlimited().into_response(),
        };
        // Whole seconds, after which it is let through for sure.
        let again = spent.again();
        let part = u64::from(again.subsec_nanos() > 0);
        let seconds = again.as_secs().saturating_add(part);
        let mut response = Answer::too_often(seconds).into_response();
        let _none = response.headers_mut().insert(RETRY_AFTER, seconds.into());
        response
    }
}

/// What was asked of the apps, since `began`.
#[derive(Debug)]
pub(crate) struct Rates {
    began: Instant,
    counted: Mutex<Counted>,
}

impl Default for Rates {
    fn default() -> Self {
        Self {
            began: Instant::now(),
            counted: Mutex::default(),
        }
    }
}

/// A request for something of an app, before it is answered.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Wish<'request> {
    app: (SpaceId, &'request AppName),
    method: &'request Method,
    /// The path that it asks the app for, and a query.
    target: &'request str,
    /// Where it comes from, if that is known.
    from: Option<Network>,
}

impl<'request> Wish<'request> {
    /// One for `target`, a path and a query, of `app`, by `method`.
    pub(crate) const fn of(
        app: (SpaceId, &'request AppName),
        (method, target): (&'request Method, &'request str),
        from: Option<Network>,
    ) -> Self {
        Self {
            app,
            method,
            target,
            from,
        }
    }
}

impl Rates {
    /// Counts `wish` for where it comes from, before more of it is read, as
    /// `limits` say.
    ///
    /// # Errors
    ///
    /// [`Refusal`], when it is not to be answered.
    pub(crate) fn come(&self, wish: Wish<'_>, limits: &Rules) -> Result<(), Refusal> {
        let whom = |rule: &Rule| match rule.each() {
            Each::Address => wish.from.map(Who::From),
            Each::Caller => None,
        };
        self.count(wish, limits, whom)
    }

    /// Counts `wish` for whoever `signed` it, or for where it comes from if
    /// nobody did, as `limits` say of the version of the app that answers.
    /// [`Self::come`] counted it as `before` say.
    ///
    /// # Errors
    ///
    /// [`Refusal`], when it is not to be answered.
    pub(crate) fn known(
        &self,
        wish: Wish<'_>,
        (before, limits): (&Rules, &Rules),
        signed: Option<&Principal>,
    ) -> Result<(), Refusal> {
        let counted = before.all().unwrap_or_default();
        let whom = |rule: &Rule| {
            let signed = signed.copied().map(Who::Signed);
            let from = wish.from.map(Who::From);
            match rule.each() {
                Each::Address if counted.contains(rule) => None,
                Each::Address => from,
                Each::Caller => signed.or(from),
            }
        };
        self.count(wish, limits, whom)
    }

    /// Counts `wish` as each of the `limits` on it says, for `whom` it says.
    fn count(
        &self,
        wish: Wish<'_>,
        limits: &Rules,
        whom: impl Fn(&Rule) -> Option<Who>,
    ) -> Result<(), Refusal> {
        if limits.all().is_none() {
            return Err(Refusal::Unreadable);
        }
        let of = limits.of(wish.method.as_str(), wish.target);
        let takes: Vec<_> = of.filter_map(|rule| Some((rule, whom(rule)?))).collect();
        if takes.is_empty() {
            return Ok(());
        }
        let ended = self
            .counted
            .lock()
            .take(wish.app, &takes, self.began.elapsed());
        ended.map_err(Refusal::Often)
    }
}

/// How often something of an app may be asked for.
type Limit = (SpaceId, AppName, Rule);

/// The budgets of those who asked.
#[derive(Debug, Default)]
struct Counted {
    /// By the limit itself, so that they last when the app gets a new version
    /// that has it still.
    limits: BTreeMap<Limit, Budgets<Who>>,
    /// How many there are in all.
    held: usize,
    /// When those who rest were last forgotten.
    swept: Moment,
}

impl Counted {
    /// Takes of the budgets of all `takes`, limits of `app` and whom each
    /// counts for, or of none.
    ///
    /// # Errors
    ///
    /// When one has too little left, that which has so for longest.
    fn take(
        &mut self,
        (space, app): (SpaceId, &AppName),
        takes: &[(&Rule, Who)],
        now: Moment,
    ) -> Result<(), Spent> {
        let of_app = |rule: &Rule| (space, app.clone(), rule.clone());
        let takes = takes.iter().map(|(rule, who)| {
            let pace = Pace::of(rule.times(), rule.per());
            (of_app(rule), who, pace)
        });
        let takes: Vec<_> = takes.collect();
        let spent = takes.iter().filter_map(|(limit, who, pace)| {
            let budgets = self.limits.get(limit)?;
            budgets.look(who, *pace, now).err()
        });
        if let Some(longest) = spent.max_by_key(|spent| spent.again()) {
            return Err(longest);
        }
        self.sweep(now);
        for (limit, who, pace) in takes {
            let has_room = self.held < MOST;
            let budgets = self.limits.entry(limit).or_default();
            // Whoever is counted already goes on being.
            if has_room || budgets.has(who) {
                let before = budgets.len();
                let _looked = budgets.take(*who, pace, now);
                let others = self.held.saturating_sub(before);
                self.held = others.saturating_add(budgets.len());
            }
        }
        Ok(())
    }

    /// Forgets those whose budgets are full at `now`, unless it did lately.
    fn sweep(&mut self, now: Moment) {
        let every = if self.held < MOST { SWEEPS } else { URGENT };
        if now.saturating_sub(self.swept) < every {
            return;
        }
        self.swept = now;
        self.limits.retain(|_, budgets| {
            budgets.forget(now);
            !budgets.is_empty()
        });
        self.held = self.limits.values().map(Budgets::len).sum();
    }
}

#[cfg(test)]
mod tests {
    use std::net::Ipv6Addr;
    use std::time::Duration;

    use hyper::Method;
    use oleaph_crypto::{Algorithm, Principal, SigningKey};
    use oleaph_doors::Network;
    use oleaph_rates::{Rule, Rules};
    use oleaph_shard::SpaceId;
    use oleaph_storage::AppName;

    use super::{Counted, MOST, Rates, Refusal, SWEEPS, Spent, URGENT, Who, Wish};

    const START: Duration = Duration::from_secs(100);

    fn shop() -> AppName {
        "shop".parse().unwrap()
    }

    /// The network that `number` tells from others.
    fn network(number: u16) -> Network {
        let address = Ipv6Addr::new(0x2001, 0xdb8, 0, number, 0, 0, 0, 1);
        Network::of(address.into()).unwrap()
    }

    fn principal(seed: u8) -> Principal {
        let key = SigningKey::from_seed(Algorithm::Ed25519, [seed; 32]);
        Principal::of(&key.verifying_key())
    }

    fn wish(app: &AppName, from: Option<Network>) -> Wish<'_> {
        let asked = (&Method::POST, "/login?next=/");
        Wish::of((SpaceId::DEFAULT, app), asked, from)
    }

    #[test]
    fn each_address_is_counted_by_itself_and_before_who_asks_is_known() {
        let (rates, app) = (Rates::default(), shop());
        let limits = Rules::read("1 60000 address POST /login\n1 60000 caller /a");
        let [one, other] = [0, 1].map(|number| wish(&app, Some(network(number))));
        assert_eq!(rates.come(one, &limits), Ok(()));
        // It was counted already.
        assert_eq!(rates.known(one, (&limits, &limits), None), Ok(()));
        let is_refused = |ended| matches!(ended, Err(Refusal::Often(_)));
        assert!(is_refused(rates.come(one, &limits)));
        assert_eq!(rates.come(other, &limits), Ok(()));
        // The version that answers sets a limit that the other does not.
        let since = (&Rules::default(), &limits);
        assert!(is_refused(rates.known(one, since, None)));
        let other_app = "bank".parse().unwrap();
        assert_eq!(rates.come(wish(&other_app, one.from), &limits), Ok(()));
        // Where nobody knows whence it comes, nobody is to be counted.
        let nowhere = wish(&app, None);
        for _ in 0..2 {
            assert_eq!(rates.come(nowhere, &limits), Ok(()));
        }
    }

    //= docs/apps.md#limit-how-often-each-may-ask
    //# Where nobody signed it, its address counts.
    #[test]
    fn a_caller_is_counted_wherever_from_and_an_address_where_nobody_signed() {
        let (rates, app) = (Rates::default(), shop());
        let limits = Rules::read("1 60000 caller /login");
        let [home, work] = [0, 1].map(|number| wish(&app, Some(network(number))));
        let known = |wish, signed: Option<u8>| {
            let signed = signed.map(principal);
            let limits = (&limits, &limits);
            rates.known(wish, limits, signed.as_ref()).is_ok()
        };
        assert_eq!(rates.come(home, &limits), Ok(()), "not yet known");
        assert!(known(home, Some(1)));
        assert!(!known(work, Some(1)), "the same one");
        assert!(known(home, Some(2)));
        assert!(known(home, None));
        assert!(!known(home, None));
        assert!(known(work, None));
        assert!(known(wish(&app, None), None));
    }

    //= docs/apps.md#limit-how-often-each-may-ask
    //# A new version of the app that has the same limit goes on counting.
    #[test]
    fn a_limit_lasts_from_one_version_to_the_next() {
        let (rates, app) = (Rates::default(), shop());
        let wish = wish(&app, Some(network(0)));
        let (old, new) = (
            "1 60000 address /login",
            "3 9 caller /a\n1 60000 address /login",
        );
        assert_eq!(rates.come(wish, &Rules::read(old)), Ok(()));
        assert!(rates.come(wish, &Rules::read(new)).is_err());
    }

    fn rule(text: &str) -> Rule {
        text.parse().unwrap()
    }

    fn again(ended: Result<(), Spent>) -> Duration {
        ended.unwrap_err().again()
    }

    #[test]
    fn what_one_limit_refuses_takes_of_no_other() {
        let mut counted = Counted::default();
        let app = shop();
        let (loose, tight) = (rule("2 1000 address /"), rule("1 60000 address /*"));
        let who = Who::From(network(0));
        let app = (SpaceId::DEFAULT, &app);
        let both = [(&loose, who), (&tight, who)];
        assert_eq!(counted.take(app, &both, START), Ok(()));
        assert_eq!(
            again(counted.take(app, &both, START)),
            Duration::from_secs(60)
        );
        let alone = [(&loose, who)];
        assert_eq!(counted.take(app, &alone, START), Ok(()), "one is left");
        for (ago, seconds) in [(0, "60"), (1, "60"), (1_000, "59")] {
            let now = START + Duration::from_millis(ago);
            let refused = counted.take(app, &both, now).unwrap_err();
            let response = Refusal::Often(refused).into_response();
            assert_eq!(response.headers()["retry-after"], seconds);
        }
        // The one that takes longest says when to ask again.
        assert_eq!(
            again(counted.take(app, &both, START)),
            Duration::from_secs(60)
        );
        assert_eq!(
            again(counted.take(app, &alone, START)),
            Duration::from_millis(500)
        );
    }

    #[test]
    fn those_who_rest_are_forgotten_now_and_then() {
        let mut counted = Counted::default();
        let app = shop();
        let app = (SpaceId::DEFAULT, &app);
        let (short, long) = (rule("1 1000 address /a"), rule("1 80000000 address /b"));
        let who = Who::From(network(0));
        assert_eq!(counted.take(app, &[(&short, who)], SWEEPS), Ok(()));
        assert_eq!(counted.take(app, &[(&long, who)], SWEEPS), Ok(()));
        assert_eq!((counted.limits.len(), counted.held), (2, 2));
        let other = [(&long, Who::From(network(1)))];
        let soon = SWEEPS + SWEEPS.saturating_sub(Duration::from_nanos(1));
        assert_eq!(counted.take(app, &other, soon), Ok(()));
        assert_eq!((counted.limits.len(), counted.held), (2, 3));
        let another = [(&long, Who::From(network(2)))];
        assert_eq!(counted.take(app, &another, SWEEPS * 2), Ok(()));
        assert_eq!((counted.limits.len(), counted.held), (1, 3));
    }

    #[test]
    fn a_full_table_still_counts_whom_it_knows() {
        let mut counted = Counted::default();
        let app = shop();
        let app = (SpaceId::DEFAULT, &app);
        let limit = rule("2 1000 address /");
        let who = Who::From(network(0));
        assert_eq!(counted.take(app, &[(&limit, who)], SWEEPS), Ok(()));
        // As though others were there too.
        counted.held = MOST;
        let new = [(&limit, Who::From(network(1)))];
        for _ in 0..3 {
            assert_eq!(counted.take(app, &new, SWEEPS), Ok(()), "it is let be");
        }
        let known = [(&limit, who)];
        assert_eq!(counted.take(app, &known, SWEEPS), Ok(()));
        assert!(counted.take(app, &known, SWEEPS).is_err());
        assert_eq!(counted.held, MOST);
        // It looks for room sooner than it would otherwise.
        assert_eq!(counted.take(app, &new, SWEEPS + URGENT), Ok(()));
        assert_eq!(counted.held, 1);
    }
}
