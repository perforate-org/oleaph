//! A space is brought back as it was at a moment gone by.

use oleaph_bft::Bygone;
use oleaph_meta::tenants::recalling;

use super::*;

/// The directory and three shards, each of which believes the others, with what
/// every shard was at the end of each second.
struct Sides {
    directory: Side,
    shards: [Side; 3],
    past: Vec<[Side; 3]>,
}

const ALL: [ShardId; 3] = [EAST, WEST, NORTH];

fn place(shard: ShardId) -> usize {
    ALL.iter().position(|one| *one == shard).unwrap()
}

impl Sides {
    /// Where `SHOP` was opened on `EAST` in second 1.
    fn new() -> Self {
        let rules = Tenants::new([Principal::of(&steward().verifying_key())]);
        let mut directory = Side::new(DIRECTORY, &ALL, Arc::new(rules));
        for shard in ALL {
            done(&share(&mut directory, shard));
        }
        let believes = [DIRECTORY, EAST, WEST, NORTH];
        let shards = ALL.map(|here| Side::new(here, &believes, Arc::new(Shared::new(DIRECTORY))));
        let mut sides = Self {
            directory,
            shards,
            past: Vec::new(),
        };
        sides.tick();
        assert_eq!(opens(&mut sides.directory, "shop"), EAST);
        sides.runs();
        sides
    }

    /// The end of this second.
    fn tick(&mut self) {
        self.past.push(self.shards.clone());
        let now = seconds(u64::try_from(self.past.len()).unwrap());
        for side in self.shards.iter_mut().chain([&mut self.directory]) {
            side.clock = now;
            let _none = side.height(now, &[]);
        }
    }

    fn side(&mut self, shard: ShardId) -> &mut Side {
        &mut self.shards[place(shard)]
    }

    /// Has every shard run what it is asked.
    fn runs(&mut self) {
        for (side, here) in self.shards.iter_mut().zip(ALL) {
            loop {
                let ran = Errand::ran(side.ledger.kv()).unwrap();
                if Tenants::errand(self.directory.ledger.kv(), here, ran)
                    .unwrap()
                    .is_none()
                {
                    break;
                }
                run(&self.directory, side, ran);
            }
        }
    }

    /// Writes `value` to `SHOP` on `shard`.
    fn writes(&mut self, shard: ShardId, value: &str) {
        let batch = WriteBatch::new().put(SHOP.key(b"said"), value);
        done(&write(self.side(shard), batch));
    }

    /// What `SHOP` holds on `shard`.
    fn says(&mut self, shard: ShardId) -> String {
        let value = self.side(shard).ledger.kv().get(&SHOP.key(b"said"));
        String::from_utf8(value.unwrap().unwrap().into_owned()).unwrap()
    }

    fn asks(&mut self, asked: &Ask) -> Settled {
        ask(&mut self.directory, asked, None)
    }

    /// Has the directory learn what it waits for, as the shard proves it.
    fn learns(&mut self) -> Settled {
        let (shard, _) = listed(&self.directory).awaits(SHOP).unwrap();
        learn(&mut self.directory, &self.shards[place(shard)])
    }

    /// Moves `SHOP` from one shard to the other, which then hold nothing but it there.
    fn moves(&mut self, from: ShardId, to: ShardId) {
        done(&shift(&mut self.directory, to));
        self.runs();
        self.comes(from, to);
    }

    /// Brings `SHOP`, which is on its way.
    fn comes(&mut self, from: ShardId, to: ShardId) {
        let (mut giver, mut taker) = (self.side(from).clone(), self.side(to).clone());
        bring(&mut giver, &mut taker);
        (*self.side(from), *self.side(to)) = (giver, taker);
        done(&self.learns());
        self.runs();
        done(&self.learns());
    }

    /// What the shard that takes `SHOP` as it was is asked to take.
    fn bygone(&self) -> (ShardId, Bygone) {
        let Phase::Recalling(recalling) = listed(&self.directory).phase() else {
            panic!("it is not brought back");
        };
        let (to, place) = recalling.asked();
        let errand = Tenants::errand(self.directory.ledger.kv(), to, place).unwrap();
        match errand {
            Some(Errand::Recall(SHOP, _, bygone)) => (to, bygone),
            other => panic!("{other:?}"),
        }
    }

    /// Brings all that `SHOP` held in `second` to `to`.
    fn recalls(&mut self, to: ShardId, second: usize) {
        while let Some((from, state, window)) = awaited(self.side(to)).unwrap().recalled(SHOP) {
            let then = &self.past[second][place(from.shard())];
            let then = then.recollected(from.at());
            let (command, proofs) = if state.is_some() {
                (SHOP.landing(), then.show(&window).unwrap())
            } else {
                let (testimony, proofs) = then.begin(SHOP).unwrap();
                (testimony.to_bytes().unwrap(), proofs)
            };
            done(&self.side(to).takes(command, proofs));
        }
    }

    /// The spaces that are to come from the record of `shard`.
    fn from(&self, shard: ShardId) -> Vec<(Tenant, ShardId)> {
        let kv = self.directory.ledger.kv();
        let window = recalling::from(shard, 9).unwrap();
        let keys = kv.iter().map(|entry| entry.unwrap().0);
        let listed = keys.filter(|key| window.span().contains(key));
        let coming = listed.map(|key| {
            let tenant = recalling::listed(&key).unwrap();
            let listed = Tenants::listed(kv, tenant).unwrap().unwrap();
            (tenant, listed.goes_to().unwrap())
        });
        coming.collect()
    }

    /// How many records the directory has under `prefix`.
    fn count(&self, prefix: &str) -> usize {
        let all = self.directory.ledger.kv().iter().map(Result::unwrap);
        all.filter(|(key, _)| key.starts_with(prefix.as_bytes()))
            .count()
    }
}

/// Asks for `SHOP` as it was at the end of `second`, which is as the next begins.
fn back_to(second: u64) -> Ask {
    at(second.strict_add(1))
}

fn at(second: u64) -> Ask {
    Ask::Recall(SHOP, Deadline::from_nanos(seconds(second).get()))
}

#[test]
fn a_space_takes_the_place_of_what_it_is_once_it_came_back() {
    let mut sides = Sides::new();
    sides.writes(EAST, "one");
    sides.tick();
    sides.writes(EAST, "two");
    sides.tick();
    done(&sides.asks(&back_to(1)));
    let (to, bygone) = sides.bygone();
    assert_eq!(to, WEST, "the emptiest");
    assert_eq!(bygone.shard(), EAST);
    assert!(bygone.believes(&vouchers(EAST)));
    assert_eq!(sides.from(EAST), [(SHOP, WEST)]);
    assert_eq!(
        listed(&sides.directory).phase().to_string(),
        "coming back at s4"
    );

    sides.runs();
    sides.writes(EAST, "three");
    assert!(
        refusal(&sides.learns()).contains("no proof shows"),
        "nothing came"
    );
    sides.recalls(WEST, 1);
    done(&sides.learns());
    assert!(matches!(listed(&sides.directory).phase(), Phase::Moving(_)));
    sides.writes(EAST, "four");
    sides.runs();
    sides.comes(EAST, WEST);
    assert_eq!(listed(&sides.directory).shard(), WEST);
    assert_eq!(listed(&sides.directory).awaits(SHOP), None);
    assert_eq!(sides.says(WEST), "one");
    assert_eq!(sides.from(EAST), []);
    assert!(held(sides.side(EAST)).is_empty(), "erased");

    // What it was until it came back is there to go back to.
    sides.tick();
    sides.writes(WEST, "five");
    sides.tick();
    done(&sides.asks(&back_to(4)));
    let (to, bygone) = sides.bygone();
    assert_eq!((to, bygone.shard()), (EAST, WEST), "where it landed");
    done(&sides.asks(&Ask::Keep(SHOP)));
    sides.runs();
    done(&sides.learns());
    done(&sides.asks(&back_to(2)));
    let (to, bygone) = sides.bygone();
    assert_eq!((to, bygone.shard()), (EAST, EAST), "where it was then");
    sides.runs();
    sides.recalls(EAST, 2);
    done(&sides.learns());
    sides.runs();
    sides.comes(WEST, EAST);
    assert_eq!(sides.says(EAST), "two");

    done(&sides.asks(&Ask::Erase(SHOP)));
    sides.runs();
    done(&sides.learns());
    for prefix in ["tenants/was/", "tenants/recalling/", "tenants/errand/"] {
        assert_eq!(sides.count(prefix), 0, "{prefix}");
    }
}

#[test]
fn a_space_comes_back_with_what_was_written_right_after_it_moved() {
    let mut sides = Sides::new();
    sides.writes(EAST, "one");
    sides.moves(EAST, WEST);
    sides.writes(WEST, "two");
    sides.tick();
    sides.writes(WEST, "three");
    done(&sides.asks(&back_to(1)));
    let (to, bygone) = sides.bygone();
    assert_eq!(
        bygone.shard(),
        WEST,
        "where it was by the end of the second"
    );
    sides.runs();
    sides.recalls(to, 1);
    done(&sides.learns());
    sides.runs();
    sides.comes(WEST, to);
    assert_eq!(sides.says(to), "two");
}

#[test]
fn a_space_stays_as_it_is_if_its_owner_wants_so() {
    for erases in [false, true] {
        let mut sides = Sides::new();
        sides.writes(EAST, "one");
        sides.tick();
        done(&sides.asks(&back_to(1)));
        sides.runs();
        sides.tick();
        sides.recalls(WEST, 1);
        let asked = if erases {
            Ask::Erase(SHOP)
        } else {
            Ask::Keep(SHOP)
        };
        done(&sides.asks(&asked));
        assert_eq!(sides.from(EAST), []);
        sides.runs();
        assert!(held(sides.side(WEST)).is_empty(), "what came is erased");
        done(&sides.learns());
        if erases {
            done(&sides.learns());
            assert_eq!(sides.count("tenants/entry/"), 0);
            assert_eq!(sides.count("tenants/errand/"), 0);
        } else {
            assert_eq!(listed(&sides.directory).awaits(SHOP), None);
            assert_eq!(sides.says(EAST), "one");
            sides.moves(EAST, WEST);
            assert_eq!(sides.says(WEST), "one");
        }
    }
}

#[test]
fn only_its_owner_brings_a_space_back_and_only_from_a_moment_that_is_kept() {
    let mut sides = Sides::new();
    sides.tick();
    let why = |settled: Settled| refusal(&settled);
    let other = back_to(1).to_bytes().unwrap();
    let other = why(sides.directory.settle(&steward(), other, None));
    assert!(other.contains("is not the owner"), "{other}");
    let kept = why(sides.asks(&Ask::Keep(SHOP)));
    assert!(kept.contains("t1 is not being brought back"), "{kept}");
    let keeps = Ask::Keep(SHOP).to_bytes().unwrap();
    let keeps = why(sides.directory.settle(&steward(), keeps, None));
    assert!(keeps.contains("is not the owner"), "{keeps}");
    let unkept = "nothing is kept of what was there at";
    assert!(why(sides.asks(&back_to(2))).contains(unkept), "it is now");
    let days = 90 * 86_400;
    let now = seconds(days + 2);
    sides.directory.clock = now;
    let _none = sides.directory.height(now, &[]);
    assert!(why(sides.asks(&back_to(1))).contains(unkept), "long ago");
    done(&sides.asks(&back_to(2)));

    let again = why(sides.asks(&back_to(2)));
    assert_eq!(again, "t1 is being brought back as it was");
    let moved = why(shift(&mut sides.directory, NORTH));
    assert_eq!(moved, "t1 is being brought back as it was");
    done(&sides.asks(&Ask::Keep(SHOP)));
    let early = why(sides.asks(&back_to(2)));
    assert!(early.contains("t1 is still moving"), "{early}");
}

#[test]
fn a_space_that_has_its_shard_to_itself_is_not_brought_back_alone() {
    let mut sides = Sides::new();
    sides.tick();
    let reserve = Ask::Reserve(SHOP, EAST).to_bytes().unwrap();
    done(&sides.directory.settle(&steward(), reserve, None));
    let alone = refusal(&sides.asks(&back_to(1)));
    assert_eq!(
        alone,
        "t1 has its shard to itself, which is to be restored whole"
    );
}

#[test]
fn a_space_comes_back_only_where_another_shard_has_room() {
    let (mut directory, mut east) = sides();
    assert_eq!(opens(&mut directory, "shop"), EAST);
    run(&directory, &mut east, 0);
    directory.clock = seconds(9);
    let _none = directory.height(seconds(9), &[]);
    let settled = ask(&mut directory, &back_to(1), None);
    assert_eq!(refusal(&settled), "no shard takes spaces");
}

#[test]
fn whoever_decided_a_shard_about_then_may_say_what_it_held() {
    let mut sides = Sides::new();
    let mut names = vec![vouchers(EAST).name()];
    // The directory learns of the epochs 1 to 4 in the seconds 10 to 40.
    let members = [
        MEMBERS,
        [12, 13, 14, 15],
        MEMBERS,
        [12, 13, 14, 15],
        MEMBERS,
    ];
    for (epoch, pair) in (1..).zip(members.windows(2)) {
        sides.directory.clock = seconds(epoch * 10);
        let next = (epoch, pair[1].as_slice());
        done(&succeed(&mut sides.directory, EAST, next, &pair[0]));
        names.push(stands(&sides.directory, EAST).unwrap().vouchers().name());
    }
    sides.directory.clock = seconds(50);
    for (second, from, to) in [
        (5, 0, 1),
        (9, 0, 1),
        (10, 0, 2),
        (25, 1, 3),
        (39, 2, 4),
        (40, 3, 4),
        (49, 3, 4),
    ] {
        done(&sides.asks(&at(second)));
        let (to_shard, bygone) = sides.bygone();
        let expected = Bygone::new(
            EAST,
            Deadline::from_nanos(seconds(second).get()),
            names[from..=to].iter().copied().collect(),
        );
        assert_eq!(bygone, expected, "{second}");
        done(&sides.asks(&Ask::Keep(SHOP)));
        sides.runs();
        done(&sides.learns());
        assert_ne!(to_shard, EAST);
    }
}

#[test]
fn where_a_space_was_is_forgotten_in_time() {
    let mut sides = Sides::new();
    sides.tick();
    sides.moves(EAST, WEST);
    sides.tick();
    sides.moves(WEST, EAST);
    assert_eq!(sides.count("tenants/was/"), 2);
    let days = 90 * 86_400;
    // It lands a second before it is surely there: the first was until second 3.
    for (second, (from, to)) in [(days + 1, (EAST, WEST)), (days + 2, (WEST, EAST))] {
        let now = seconds(second);
        for side in sides.shards.iter_mut().chain([&mut sides.directory]) {
            side.clock = now;
            let _none = side.height(now, &[]);
        }
        sides.moves(from, to);
        assert_eq!(sides.count("tenants/was/"), 3, "{second}");
    }
}
