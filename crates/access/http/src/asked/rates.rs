//! How often each asked the apps for what their authors set limits on
//! ([`oleaph_rates`]), and what fuel the answers burned, as this node saw it.
//!
//! It is counted in memory, so that a request that is turned away costs next to
//! nothing, and only for this node: the others count what comes to them.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use http_body_util::Full;
use hyper::body::Bytes;
use hyper::{Method, Response};
use oleaph_crypto::Principal;
use oleaph_doors::{Allowance, Budgets, Moment, Network, Pace, Spent};
use oleaph_rates::{Each, Most, Rule, Rules};
use oleaph_shard::SpaceId;
use oleaph_storage::{AppName, Deadline, Interpreted, Metered, Pauses};
use oleaph_turns::Sender;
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
    /// Whoever asks did so too often, or for too much.
    Often(Spent),
    /// Nobody knows how often they may.
    Unreadable,
    /// Nobody may ask for this for so long.
    Paused(Duration),
}

impl Refusal {
    /// The response that says so, and when to ask again.
    pub(crate) fn into_response(self) -> Response<Full<Bytes>> {
        self.into_answer().into_response()
    }

    /// The answer that does.
    pub(crate) fn into_answer(self) -> Answer {
        match self {
            Self::Often(spent) => Answer::too_often(spent.again()),
            Self::Unreadable => Answer::unlimited(),
            Self::Paused(again) => Answer::paused(again),
        }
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

    /// Looks whether it is for something that nobody may ask the app for at
    /// `now`, as `pauses` say. Each replica of the app's shards does as well:
    /// here it costs less.
    ///
    /// # Errors
    ///
    /// [`Refusal::Paused`], when it is.
    pub(crate) fn pause(self, pauses: &Pauses, now: Deadline) -> Result<(), Refusal> {
        let until = pauses.until((self.method.as_str(), self.target), now);
        until.map_or(Ok(()), |until| Err(Refusal::Paused(until.since(now))))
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
    /// [`Self::come`] counted it as `before` say. What answering it burns is
    /// to be put on the tab.
    ///
    /// # Errors
    ///
    /// [`Refusal`], when it is not to be answered.
    pub(crate) fn known(
        self: &Arc<Self>,
        wish: Wish<'_>,
        (before, limits): (&Rules, &Rules),
        signed: Option<&Principal>,
    ) -> Result<Tab, Refusal> {
        let counted = before.all().unwrap_or_default();
        let whom = |rule: &Rule| {
            let signed = signed.copied().map(Who::Signed);
            let from = wish.from.map(Who::From);
            match rule.each() {
                Each::Address => from,
                Each::Caller => signed.or(from),
            }
        };
        self.count(wish, limits, |rule| {
            let is_counted = rule.each() == Each::Address && counted.contains(rule);
            whom(rule).filter(|_| !is_counted)
        })?;
        let of = limits.of(wish.method.as_str(), wish.target);
        let of_fuel = of.filter(|rule| matches!(rule.most(), Most::Fuel(_)));
        let payers: Vec<_> = of_fuel
            .filter_map(|rule| Some((rule.clone(), whom(rule)?)))
            .collect();
        let (space, app) = wish.app;
        let open = (!payers.is_empty()).then(|| {
            Arc::new(Open {
                rates: Arc::clone(self),
                app: (space, app.clone()),
                payers,
            })
        });
        Ok(Tab {
            open,
            ..Tab::of(wish.from)
        })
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

/// Whom the calls that answer a request are put down to.
#[derive(Debug, Clone, Default)]
pub(crate) struct Tab {
    /// Who pays for the fuel that they burn, as limits of the app say: nobody,
    /// where it has none for fuel.
    open: Option<Arc<Open>>,
    /// Where it comes from, if that is known.
    from: Option<Sender>,
}

#[derive(Debug)]
struct Open {
    rates: Arc<Rates>,
    app: (SpaceId, AppName),
    payers: Vec<(Rule, Who)>,
}

impl Tab {
    /// That of a request from `from`, for which nobody pays.
    pub(crate) fn of(from: Option<Network>) -> Self {
        Self {
            open: None,
            from: from.map(Sender::at),
        }
    }

    /// Where the request comes from, if that is known.
    pub(crate) const fn sender(&self) -> Option<Sender> {
        self.from
    }

    /// What `ran`, a call of the app, came to. What it burned is put on the
    /// tab.
    pub(crate) fn put(&self, ran: Metered) -> Interpreted {
        if let Some(open) = &self.open {
            let (now, burned) = (open.rates.began.elapsed(), ran.burned());
            open.rates.counted.lock().owe(open, burned, now);
        }
        ran.into_reply()
    }

    /// Whether whoever pays has fuel left for one more call.
    ///
    /// # Errors
    ///
    /// [`Refusal`], when they do not.
    pub(crate) fn left(&self) -> Result<(), Refusal> {
        let Some(open) = &self.open else {
            return Ok(());
        };
        let (space, app) = &open.app;
        let payers: Vec<_> = open.payers.iter().map(|(rule, who)| (rule, *who)).collect();
        let now = open.rates.began.elapsed();
        let left = open.rates.counted.lock().left((*space, app), &payers, now);
        left.map_err(Refusal::Often)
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
    /// counts for, or of none. Of one for fuel nothing is taken yet
    /// ([`Self::owe`]).
    ///
    /// # Errors
    ///
    /// As [`Self::left`].
    fn take(
        &mut self,
        (space, app): (SpaceId, &AppName),
        takes: &[(&Rule, Who)],
        now: Moment,
    ) -> Result<(), Spent> {
        self.left((space, app), takes, now)?;
        self.sweep(now);
        for (rule, who) in takes {
            let Most::Times(times) = rule.most() else {
                continue;
            };
            let pace = Pace::of(times, rule.per());
            let limit = (space, app.clone(), (*rule).clone());
            self.change(limit, *who, |budgets| {
                let _looked = budgets.take(*who, pace, now);
            });
        }
        Ok(())
    }

    /// Looks whether the budgets of all `takes` have enough left for once
    /// more.
    ///
    /// # Errors
    ///
    /// When one has too little left, that which has so for longest.
    fn left(
        &self,
        (space, app): (SpaceId, &AppName),
        takes: &[(&Rule, Who)],
        now: Moment,
    ) -> Result<(), Spent> {
        let spent = takes.iter().filter_map(|(rule, who)| {
            let limit = (space, app.clone(), (*rule).clone());
            let budgets = self.limits.get(&limit)?;
            match rule.most() {
                Most::Times(times) => {
                    let pace = Pace::of(times, rule.per());
                    budgets.look(who, pace, now).err()
                }
                Most::Fuel(fuel) => {
                    let most = Allowance::new(fuel, rule.per());
                    budgets.left(who, most, now).err()
                }
            }
        });
        let longest = spent.max_by_key(|spent| spent.again());
        longest.map_or(Ok(()), Err)
    }

    /// Notes that those who pay as `open` says `burned` so much more.
    fn owe(&mut self, open: &Open, burned: u64, now: Moment) {
        self.sweep(now);
        for (rule, who) in &open.payers {
            let Most::Fuel(fuel) = rule.most() else {
                continue;
            };
            let most = Allowance::new(fuel, rule.per());
            let (space, app) = open.app.clone();
            self.change((space, app, rule.clone()), *who, |budgets| {
                budgets.owe(*who, (most, burned), now);
            });
        }
    }

    /// Has `change` change the budget of `who` for `limit`, if there is room
    /// for it. Whoever is counted already goes on being.
    fn change(&mut self, limit: Limit, who: Who, change: impl FnOnce(&mut Budgets<Who>)) {
        let has_room = self.held < MOST;
        let budgets = self.limits.entry(limit).or_default();
        if has_room || budgets.has(&who) {
            let before = budgets.len();
            change(budgets);
            let others = self.held.saturating_sub(before);
            self.held = others.saturating_add(budgets.len());
        }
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

    use super::{
        Arc, Counted, Interpreted, MOST, Metered, Rates, Refusal, SWEEPS, Spent, Tab, URGENT, Who,
        Wish,
    };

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
        let (rates, app) = (Arc::<Rates>::default(), shop());
        let limits = Rules::read("1 60000 address POST /login\n1 60000 caller /a");
        let [one, other] = [0, 1].map(|number| wish(&app, Some(network(number))));
        assert_eq!(rates.come(one, &limits), Ok(()));
        // It was counted already.
        assert!(rates.known(one, (&limits, &limits), None).is_ok());
        assert!(matches!(rates.come(one, &limits), Err(Refusal::Often(_))));
        assert_eq!(rates.come(other, &limits), Ok(()));
        // The version that answers sets a limit that the other does not.
        let since = (&Rules::default(), &limits);
        let known = rates.known(one, since, None);
        assert!(matches!(known, Err(Refusal::Often(_))));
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
        let (rates, app) = (Arc::<Rates>::default(), shop());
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
        let (rates, app) = (Arc::<Rates>::default(), shop());
        let wish = wish(&app, Some(network(0)));
        let (old, new) = (
            "1 60000 address /login",
            "3 9 caller /a\n1 60000 address /login",
        );
        assert_eq!(rates.come(wish, &Rules::read(old)), Ok(()));
        assert!(rates.come(wish, &Rules::read(new)).is_err());
    }

    /// Puts `burned` on `tab`.
    fn burn(tab: &Tab, burned: u64) {
        let ran = Metered::new(Interpreted::Replied(b"ok".to_vec()), burned);
        let reply = tab.put(ran);
        assert_eq!(reply.bytes(), b"ok");
    }

    //= docs/apps.md#limit-how-much-fuel-each-may-burn
    //# Each may ask while some of the fuel is left.
    #[test]
    fn whoever_burned_the_fuel_waits_and_nobody_else() {
        let (rates, app) = (Arc::<Rates>::default(), shop());
        let limits = Rules::read("100fuel 60000 address /*\n50fuel 60000 caller /login");
        let [one, other] = [0, 1].map(|number| wish(&app, Some(network(number))));
        let known = |wish, signed: u8| {
            let signed = principal(signed);
            rates.known(wish, (&limits, &limits), Some(&signed))
        };
        let tab = known(one, 1).unwrap();
        burn(&tab, 49);
        assert!(tab.left().is_ok() && known(one, 1).is_ok());
        burn(&tab, 41);
        assert!(tab.left().is_err(), "of the caller's");
        assert!(known(other, 1).is_err(), "wherever from");
        assert_eq!(rates.come(one, &limits), Ok(()), "10 of the address's");
        // Another one from there burns the rest.
        burn(&known(one, 2).unwrap(), 11);
        assert!(matches!(rates.come(one, &limits), Err(Refusal::Often(_))));
        assert_eq!(rates.come(other, &limits), Ok(()));
        assert!(known(other, 3).is_ok());
    }

    #[test]
    fn where_no_limit_is_for_fuel_nobody_pays() {
        let (rates, app) = (Arc::<Rates>::default(), shop());
        let limits = Rules::read("5 60000 address /login\n1fuel 60000 address /a");
        let wish = wish(&app, Some(network(0)));
        let tab = rates.known(wish, (&limits, &limits), None).unwrap();
        assert!(tab.open.is_none());
        assert!(tab.sender().is_some(), "known all the same");
        burn(&tab, u64::MAX);
        assert!(tab.left().is_ok());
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
