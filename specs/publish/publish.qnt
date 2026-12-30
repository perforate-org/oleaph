// -*- mode: Bluespec; -*-

/// Who puts a new version of an app on a BFT shard, when it is a job of a
/// CI service that asks for it and no one keeps a key for it there. The
/// code: `crates/replication/bft/src/replica/rules/apps/versions/publishing.rs`.
///
/// A CI service (GitHub Actions, GitLab CI) signs a short-lived token that
/// says which repository a job runs for, on what event, and one string the
/// job chose, its audience. The controllers of a space register such
/// jobs as publishers of an app, each with a right:
///
/// - `pr`: to put versions of the app's stand-in for a pull request, which
///   has data of its own;
/// - `candidate`: to put a version next to the live one, for a controller to
///   make live;
/// - `live`: to make a version live, or a candidate, or to give one to some
///   people first (the right it asks for is `first`), whom it becomes live for
///   stage by stage (`specs/rollout`).
///
/// A job says what it asks for in full, and has the audience be the hash of
/// that: the space and app (`at`), the right, the hash of the version's
/// body, and after how many changes of the live version it is to come
/// (`turn`). So the token is no secret worth having: whoever takes it can
/// ask for the very same and no more. This is why neither a key of the job
/// nor a first word before the token is called for.
///
/// The ledger takes the token and writes down a pass: the version's body
/// comes after it, in parts, which are what their hashes say whoever sends
/// them. When it is all there, the version is put in place, if all that the
/// pass stands on still does.
///
/// Members check the token's signature at one place in the ledger's order,
/// so they must agree on the service's keys. Each looks at the service's
/// list for itself and says in the ledger what it saw. A key counts while a
/// quorum saw it within the last `Fresh` ticks of the ledger's clock. Up to
/// `F` members lie, and as many more may be deceived on their way to the
/// service.
///
/// A change of the live version by hand, a candidate's or back to a version
/// that was live before, is one a controller signed, for one `turn` as well.
/// So is a version that some people get first. That it begins counts as a
/// change, and so does that it is stopped, by hand or by what failed. That
/// everybody has it does not: a push that began meanwhile knew of it.
///
/// The model is at the level of whole commands of one shard, which applies
/// them in one order. What it takes as given:
///
/// - The service signs what is so, and its keys are its own until `Fresh`
///   ticks after it took them off its list. Then anyone has them.
/// - Jobs for a push to the repository ask for what was built from it: what
///   a poisoned build makes is not told apart, by this or any token. Jobs
///   for pull requests, for forks, and of others' repositories ask for
///   whatever they like.
/// - Everyone sees every token and signature at once, and may bring it to the
///   ledger whenever they like.
/// - A name of a repository may pass to another repository. Its number does
///   not.
///
/// A CFT space follows the same rules, with the word of its meta shard's
/// leader for a quorum's.
module publishing {
  // ------------------------------------------------------------------
  // Parameters
  // ------------------------------------------------------------------

  const F: int
  const Members: Set[int]
  /// The members that lie, and those that are shown a false list.
  const Corrupt: Set[int]
  const Deceived: Set[int]
  /// For how many ticks what a member saw counts, and those a token, a pass
  /// and a controller's signature last.
  const Fresh: int
  const Life: int
  /// The right the push jobs of the repository are registered with.
  const Right: str
  /// How many candidates are kept: the oldest goes first.
  const MostCandidates: int
  /// Bounds for the checker.
  const MaxTime: int
  const MaxKey: int
  const MostTokens: int
  const MostTurns: int

  pure val Quorum: int = 2 * F + 1

  /// The app the publishers are of, and another.
  pure val Here: str = "shop"
  pure val Places: Set[str] = Set(Here, "elsewhere")

  /// The repository's number, and another's.
  pure val Ours: int = 1
  pure val Theirs: int = 2

  /// The versions built from pushes to the repository, by their bodies'
  /// hashes, and one that was not.
  pure val Built: Set[int] = Set(1, 2, 3)
  pure val Bad: int = 0

  // ------------------------------------------------------------------
  // Types
  // ------------------------------------------------------------------

  /// What a job asks for.
  type Ask = { at: str, right: str, body: int, turn: int }

  /// A token, signed with `key`, which says that a job of the repository
  /// `repo`, called `name` then, ran on `event` and chose `audience`. Its id
  /// is its own.
  type Token = {
    id: int, key: int, repo: int, name: str, event: str, audience: Ask, until: int,
  }

  /// Whom the controllers let put what.
  type Publisher = { repo: int, name: str, event: str, right: str }

  /// A token the ledger took, for the publisher `of`.
  type Pass = { id: int, of: int, ask: Ask, until: int }

  /// `by`'s signature that `body` be live, or given to some people first,
  /// after so many changes.
  type Signature = { by: str, right: str, body: int, turn: int, until: int }

  /// Ghost: a change of the live version: which it was, by whom, the turn it
  /// was meant for, and whether the publisher was one still.
  type Change = { turn: int, meant: int, body: int, by: str, stood: bool }

  // ------------------------------------------------------------------
  // State
  // ------------------------------------------------------------------

  /// The ledger's clock.
  var now: int
  /// The service's keys, `1..MaxKey`, that are on its list; the others are
  /// anyone's at the time given: from the start, or some time after they
  /// were taken off.
  var service: { listed: Set[int], loose: int -> int }
  /// The number of the repository that has the name `shop/app`.
  var named: int
  /// What each member last said it saw: by member and key, when.
  var seen: (int, int) -> int
  /// Every token there is.
  var tokens: Set[Token]
  /// Every signature there is.
  var signatures: Set[Signature]

  /// The publishers, by a number none gets twice, and how many there were.
  var publishers: int -> Publisher
  var enrolled: int
  /// The ids of the tokens taken, and the passes for them not used.
  var used: Set[int]
  var passes: Set[Pass]
  /// The live version, after how many changes it became so, and the ones
  /// that were live before.
  /// `some` holds the one that some people get first, if there is one.
  var live: { body: int, turn: int, past: Set[int], some: Set[int] }
  /// The candidates, the oldest first.
  var candidates: List[int]

  /// Ghosts: the changes of the live version, and the tokens that put
  /// something in place, with what they put.
  var changes: List[Change]
  var placed: List[{ id: int, right: str, body: int }]

  // ------------------------------------------------------------------
  // What the ledger checks
  // ------------------------------------------------------------------

  /// Whether a quorum saw `key` lately enough.
  def known(key: int): bool =
    Members.filter(n => and {
      seen.keys().contains((n, key)),
      now - seen.get((n, key)) < Fresh,
    }).size() >= Quorum

  /// What a publisher with `right` may ask for.
  pure def covers(right: str): Set[str] =
    if (right == "live") Set("live", "first", "candidate") else Set(right)

  /// Whether the token is one of the publisher's: by the repository's
  /// number, not its name.
  pure def matches(p: Publisher, t: Token): bool = and {
    p.repo == t.repo,
    p.event == t.event,
  }

  /// The change to `body` made by `by`, meant for `meant`.
  action becomes(body: int, by: str, meant: int, stood: bool): bool = all {
    live' = {
      body: body, turn: live.turn + 1, past: live.past.union(Set(live.body)), some: Set(),
    },
    changes' = changes.append({
      turn: live.turn, meant: meant, body: body, by: by, stood: stood,
    }),
  }

  /// Some people get `body` first: one that some got before it is stopped.
  action begins(body: int, by: str, meant: int, stood: bool): bool = all {
    body != live.body,
    live' = { ...live, turn: live.turn + 1, some: Set(body) },
    changes' = changes.append({
      turn: live.turn, meant: meant, body: body, by: by, stood: stood,
    }),
  }

  // ------------------------------------------------------------------
  // The world outside
  // ------------------------------------------------------------------

  action still: bool = all {
    publishers' = publishers, enrolled' = enrolled, used' = used, passes' = passes,
    live' = live, candidates' = candidates, changes' = changes, placed' = placed,
  }

  action tick: bool = all {
    now < MaxTime,
    now' = now + 1,
    service' = service, named' = named, seen' = seen, tokens' = tokens,
    signatures' = signatures, still,
  }

  /// The service puts a new key on its list.
  action add(key: int): bool = all {
    not(service.listed.contains(key)),
    service.loose.get(key) == -1,
    service' = { ...service, listed: service.listed.union(Set(key)) },
    now' = now, named' = named, seen' = seen, tokens' = tokens,
    signatures' = signatures, still,
  }

  /// It takes one off, and `Fresh` ticks later no longer looks after it.
  action retire(key: int): bool = all {
    service.listed.contains(key),
    service' = {
      listed: service.listed.exclude(Set(key)),
      loose: service.loose.set(key, now + Fresh),
    },
    now' = now, named' = named, seen' = seen, tokens' = tokens,
    signatures' = signatures, still,
  }

  /// The repository is renamed, and another takes its name.
  action rename: bool = all {
    named == Ours,
    named' = Theirs,
    now' = now, service' = service, seen' = seen, tokens' = tokens,
    signatures' = signatures, still,
  }

  action minted(t: Token): bool = all {
    tokens.size() < MostTokens,
    tokens' = tokens.union(Set(t)),
    now' = now, service' = service, named' = named, seen' = seen,
    signatures' = signatures, still,
  }

  /// A job runs, and the service signs the token it asks for.
  action job(key: int, repo: int, event: str, ask: Ask): bool = all {
    service.listed.contains(key),
    (repo == Ours and event == "push") implies and {
      ask.at == Here,
      Built.contains(ask.body),
      ask.turn == live.turn,
    },
    minted({
      id: tokens.size() + 1, key: key, repo: repo,
      name: if (named == repo) "shop/app" else "other/app",
      event: event, audience: ask, until: now + Life,
    }),
  }

  /// Someone who has a key signs whatever they like with it.
  action forge(key: int, ask: Ask): bool = all {
    not(service.listed.contains(key)),
    service.loose.get(key) != -1,
    service.loose.get(key) <= now,
    minted({
      id: tokens.size() + 1, key: key, repo: Ours, name: "shop/app", event: "push",
      audience: ask, until: MaxTime + 1,
    }),
  }

  /// Someone signs that `body` be live next: a controller only one that they
  /// were shown, as a candidate or a version of before.
  action signs(by: str, body: int): bool = signsFor(by, "live", body)
  action signsFor(by: str, right: str, body: int): bool = all {
    by == "controller" implies or {
      candidates.select(c => c == body).length() > 0,
      live.past.contains(body),
    },
    signatures' = signatures.union(Set({
      by: by, right: right, body: body, turn: live.turn, until: now + Life,
    })),
    now' = now, service' = service, named' = named, seen' = seen, tokens' = tokens, still,
  }

  // ------------------------------------------------------------------
  // The ledger
  // ------------------------------------------------------------------

  action apart: bool = all {
    now' = now, service' = service, named' = named, tokens' = tokens, signatures' = signatures,
  }

  /// Member `n` says that it saw `key` on the service's list.
  action see(n: int, key: int): bool = all {
    Corrupt.union(Deceived).contains(n) or service.listed.contains(key),
    seen' = seen.put((n, key), now),
    apart, still,
  }

  /// A controller registers `p`. The ledger takes none of a fork's jobs, and
  /// none of a pull request's with more than the right `pr`.
  action enroll(p: Publisher): bool = all {
    p.right == "pr" or p.event == "push",
    p.event != "fork",
    publishers' = publishers.put(enrolled + 1, p),
    enrolled' = enrolled + 1,
    seen' = seen, used' = used, passes' = passes, live' = live, candidates' = candidates,
    changes' = changes, placed' = placed, apart,
  }

  /// A controller strikes a publisher off.
  action strike(p: int): bool = all {
    publishers.keys().contains(p),
    publishers' = publishers.keys().exclude(Set(p)).mapBy(k => publishers.get(k)),
    enrolled' = enrolled,
    seen' = seen, used' = used, passes' = passes, live' = live, candidates' = candidates,
    changes' = changes, placed' = placed, apart,
  }

  /// Anyone brings the token `t` and asks for `ask`, as the publisher `p`.
  action redeem(t: Token, p: int, ask: Ask): bool = all {
    publishers.keys().contains(p),
    known(t.key),
    now < t.until,
    t.audience == ask,
    ask.at == Here,
    matches(publishers.get(p), t),
    covers(publishers.get(p).right).contains(ask.right),
    not(used.contains(t.id)),
    used' = used.union(Set(t.id)),
    passes' = passes.union(Set({ id: t.id, of: p, ask: ask, until: now + Life })),
    publishers' = publishers, enrolled' = enrolled, seen' = seen, live' = live,
    candidates' = candidates, changes' = changes, placed' = placed, apart,
  }

  /// The version of the pass `p` is all there, and put in place.
  action place(p: Pass): bool = all {
    now < p.until,
    publishers.keys().contains(p.of),
    passes' = passes.exclude(Set(p)),
    placed' = placed.append({ id: p.id, right: p.ask.right, body: p.ask.body }),
    if (p.ask.right == "live") all {
      p.ask.turn == live.turn,
      live.turn < MostTurns,
      becomes(p.ask.body, "publisher", p.ask.turn, publishers.keys().contains(p.of)),
      candidates' = candidates,
    } else if (p.ask.right == "first") all {
      p.ask.turn == live.turn,
      live.turn < MostTurns,
      begins(p.ask.body, "publisher", p.ask.turn, publishers.keys().contains(p.of)),
      candidates' = candidates,
    } else if (p.ask.right == "candidate") all {
      live' = live, changes' = changes,
      candidates' =
        val others = candidates.select(c => c != p.ask.body)
        (if (others.length() == MostCandidates) others.tail() else others).append(p.ask.body),
    } else all {
      live' = live, changes' = changes, candidates' = candidates,
    },
    publishers' = publishers, enrolled' = enrolled, used' = used, seen' = seen, apart,
  }

  /// Anyone brings a signature that a version be live.
  action turn(s: Signature): bool = all {
    s.by == "controller",
    now < s.until,
    s.turn == live.turn,
    live.turn < MostTurns,
    candidates.select(c => c == s.body).length() > 0 or live.past.contains(s.body),
    if (s.right == "first") begins(s.body, s.by, s.turn, true)
    else becomes(s.body, s.by, s.turn, true),
    candidates' = candidates.select(c => c != s.body),
    passes' = passes, placed' = placed,
    publishers' = publishers, enrolled' = enrolled, used' = used, seen' = seen, apart,
  }

  action onlyLive: bool = all {
    candidates' = candidates, changes' = changes, passes' = passes, placed' = placed,
    publishers' = publishers, enrolled' = enrolled, used' = used, seen' = seen, apart,
  }

  /// The version that some people got first is everybody's.
  action through: bool = all {
    live.some != Set(),
    live' = {
      body: live.some.fold(live.body, (_, body) => body), turn: live.turn,
      past: live.past.union(Set(live.body)), some: Set(),
    },
    onlyLive,
  }

  /// It is stopped: too much failed, or a controller says so.
  action stop: bool = all {
    live.some != Set(),
    live.turn < MostTurns,
    live' = { ...live, turn: live.turn + 1, some: Set() },
    onlyLive,
  }

  // ------------------------------------------------------------------
  // Runs
  // ------------------------------------------------------------------

  pure val Pushes: Publisher = { repo: Ours, name: "shop/app", event: "push", right: Right }
  pure val Pulls: Publisher = { repo: Ours, name: "shop/app", event: "pull", right: "pr" }

  /// Key 1 is on the list, and the last was never the service's.
  action init: bool = all {
    now' = 0,
    service' = {
      listed: Set(1),
      loose: 1.to(MaxKey).mapBy(k => if (k == MaxKey) 0 else -1),
    },
    named' = Ours,
    seen' = Members.map(n => (n, 1)).mapBy(_ => 0),
    tokens' = Set(),
    signatures' = Set(),
    publishers' = Map(1 -> Pushes, 2 -> Pulls),
    enrolled' = 2,
    used' = Set(),
    passes' = Set(),
    live' = { body: 1, turn: 0, past: Set(), some: Set() },
    candidates' = List(),
    changes' = List(),
    placed' = List(),
  }

  action step: bool = {
    nondet key = oneOf(1.to(MaxKey))
    nondet n = oneOf(Members)
    nondet body = oneOf(Built.union(Set(Bad)))
    nondet right = oneOf(Set("pr", "candidate", "first", "live"))
    nondet at = oneOf(Places)
    nondet meant = oneOf(0.to(MostTurns))
    val ask = { at: at, right: right, body: body, turn: meant }
    any {
      tick,
      add(key),
      retire(key),
      rename,
      see(n, key),
      job(key, Ours, "push", { ...ask, at: Here, turn: live.turn }),
      nondet repo = oneOf(Set(Ours, Theirs))
      nondet event = oneOf(Set("push", "pull", "fork"))
      job(key, repo, event, ask),
      forge(key, ask),
      nondet by = oneOf(Set("controller", "anyone"))
      nondet how = oneOf(Set("live", "first"))
      signsFor(by, how, body),
      through,
      stop,
      all {
        enrolled < 4,
        nondet p = oneOf(Set(Pushes, Pulls))
        enroll(p),
      },
      nondet p = oneOf(1.to(enrolled))
      strike(p),
      all {
        tokens != Set(),
        nondet t = oneOf(tokens)
        nondet p = oneOf(1.to(enrolled))
        nondet asked = oneOf(Set(ask, t.audience))
        redeem(t, p, asked),
      },
      all {
        passes != Set(),
        nondet p = oneOf(passes)
        place(p),
      },
      all {
        signatures != Set(),
        nondet s = oneOf(signatures)
        turn(s),
      },
    }
  }

  // ------------------------------------------------------------------
  // What must hold
  // ------------------------------------------------------------------

  /// No one but the pushes to the repository decides what runs on the app's
  /// data.
  val clean: bool = and {
    live.body != Bad,
    not(live.some.contains(Bad)),
    candidates.select(c => c == Bad).length() == 0,
  }

  //= docs/apps.md#let-a-ci-service-publish-an-app
  //# put a version next to the live one, for a controller to make live
  /// Where the pushes have the right `candidate`, only a controller makes a
  /// version live.
  val approved: bool =
    Right != "live" implies changes.select(c => c.by != "controller").length() == 0

  //= docs/apps.md#show-a-pull-request
  //# A job is refused when the live version changed after the job looked, so a
  //# slow job does not undo a newer one or a rollback.
  /// A change comes after just those that whoever asked for it knew of: it
  /// undoes none unseen, not even one back to the same version.
  val meant: bool = changes.select(c => c.meant != c.turn).length() == 0

  /// One struck off changes nothing any more.
  val standing: bool = changes.select(c => not(c.stood)).length() == 0

  //= docs/apps.md#show-a-pull-request
  //# good for one version and its files
  /// A token puts one thing in place, once: what its job asked for.
  val once: bool = and {
    placed.indices().forall(i => placed.indices().forall(j =>
      placed[i].id == placed[j].id implies i == j)),
    placed.indices().forall(i => tokens.exists(t => and {
      t.id == placed[i].id,
      t.audience.body == placed[i].body,
      t.audience.right == placed[i].right,
      t.audience.at == Here,
    })),
  }

  /// No key counts that others than the service have.
  val keysOwn: bool = 1.to(MaxKey).forall(k =>
    known(k) implies or {
      service.listed.contains(k),
      service.loose.get(k) > now,
    })

  val safety: bool = and { clean, approved, meant, standing, once, keysOwn }

  // Reached by some runs, or the above says little.
  /// A push made a version live.
  val nonePushed: bool = changes.select(c => c.by == "publisher").length() == 0
  /// Some people got one first.
  val noneFirst: bool = live.some == Set()
  /// A controller did.
  val noneApproved: bool = changes.select(c => c.by == "controller").length() == 0
  /// Someone signed with a key that was the service's.
  val noneForged: bool = tokens.forall(t => t.until <= MaxTime or t.key == MaxKey)
}

/// Pushes go live by themselves. Of four members one lies, and one is
/// deceived.
module n4live {
  import publishing(
    F = 1,
    Members = Set(1, 2, 3, 4),
    Corrupt = Set(4),
    Deceived = Set(3),
    Fresh = 2,
    Life = 2,
    Right = "live",
    MostCandidates = 2,
    MaxTime = 6,
    MaxKey = 3,
    MostTokens = 5,
    MostTurns = 4
  ).*

  pure def goes(body: int, turn: int): Ask =
    { at: Here, right: "live", body: body, turn: turn }
  pure def waits(body: int): Ask =
    { at: Here, right: "candidate", body: body, turn: 0 }
  pure def stands(body: int): Ask =
    { at: Here, right: "pr", body: body, turn: 0 }

  /// The token `id` is brought as it is, for the publisher `p`.
  action bring(id: int, p: int): bool = all {
    tokens.exists(t => t.id == id),
    nondet t = oneOf(tokens.filter(t => t.id == id))
    redeem(t, p, t.audience),
  }

  /// The version of the token `id` is there.
  action finish(id: int): bool = all {
    passes.exists(p => p.id == id),
    nondet p = oneOf(passes.filter(p => p.id == id))
    place(p),
  }

  /// A signature for `body` is brought.
  action agree(by: str, body: int): bool = all {
    signatures.exists(s => s.by == by and s.body == body),
    nondet s = oneOf(signatures.filter(s => s.by == by and s.body == body))
    turn(s),
  }

  action pushed(ask: Ask): bool = job(1, Ours, "push", ask)

  run pushTest =
    init.then(pushed(goes(2, 0))).then(bring(1, 1)).then(finish(1))
      .expect(safety and live == { body: 2, turn: 1, past: Set(1), some: Set() })

  /// Whoever takes the token can ask for nothing else with it.
  run stolenTest =
    init.then(pushed(goes(2, 0)))
      .then(all {
        nondet t = oneOf(tokens)
        redeem(t, 1, { ...t.audience, body: Bad })
      }.fail())

  /// Nor bring one that was meant for another app, which the repository may
  /// publish as well.
  run elsewhereTest =
    init.then(minted({
      id: 1, key: 1, repo: Ours, name: "shop/app", event: "push",
      audience: { ...goes(2, 0), at: "elsewhere" }, until: 2,
    })).then(bring(1, 1).fail())

  /// A token is good for once, also when its turn does not matter.
  run twiceTest =
    init.then(pushed(waits(2))).then(bring(1, 1)).then(finish(1))
      .expect(safety and candidates == List(2))
      .then(bring(1, 1).fail())

  /// And for a short time.
  run lateTest =
    init.then(pushed(goes(2, 0))).then(tick).then(see(1, 1)).then(see(2, 1)).then(see(3, 1))
      .then(tick).then(bring(1, 1).fail())

  run lateBodyTest =
    init.then(pushed(goes(2, 0))).then(bring(1, 1)).then(tick).then(tick)
      .then(finish(1).fail())

  /// Of two pushes at once, the second to be ready has to ask again.
  run raceTest =
    init.then(pushed(goes(2, 0))).then(pushed(goes(3, 0)))
      .then(bring(1, 1)).then(bring(2, 1)).then(finish(2))
      .expect(safety and live.body == 3)
      .then(finish(1).fail())

  /// A controller went back to the version before: a push from before that
  /// does not undo it, though the live version is the one it came after.
  run backTest =
    init.then(pushed(goes(2, 0))).then(pushed(goes(3, 0)))
      .then(bring(1, 1)).then(bring(2, 1)).then(finish(1))
      .then(signs("controller", 1)).then(agree("controller", 1))
      .expect(safety and live == { body: 1, turn: 2, past: Set(1, 2), some: Set() })
      .then(finish(2).fail())

  /// Some people get a version first, and then everybody.
  pure def begun(body: int, turn: int): Ask =
    { at: Here, right: "first", body: body, turn: turn }
  run firstTest =
    init.then(pushed(begun(2, 0))).then(bring(1, 1)).then(finish(1))
      .expect(safety and live == { body: 1, turn: 1, past: Set(), some: Set(2) })
      .then(through)
      .expect(safety and live == { body: 2, turn: 1, past: Set(1), some: Set() })

  /// A push from before that began does not stop it unseen.
  run overFirstTest =
    init.then(pushed(goes(3, 0))).then(pushed(begun(2, 0)))
      .then(bring(1, 1)).then(bring(2, 1)).then(finish(2)).then(finish(1).fail())

  /// It was stopped: a push from before that, even of the same version, does
  /// not bring it back.
  run stoppedTest =
    init.then(pushed(begun(2, 0))).then(bring(1, 1)).then(finish(1))
      .then(pushed(begun(2, 1))).then(bring(2, 1)).then(stop)
      .expect(safety and live == { body: 1, turn: 2, past: Set(), some: Set() })
      .then(finish(2).fail())

  /// A push made while some had the version before it goes on once everybody
  /// has that.
  run nextTest =
    init.then(pushed(begun(2, 0))).then(bring(1, 1)).then(finish(1))
      .then(pushed(begun(3, 1))).then(bring(2, 1)).then(through).then(finish(2))
      .expect(safety and live == { body: 2, turn: 2, past: Set(1), some: Set(3) })

  /// A version for everybody at once ends it.
  run atOnceTest =
    init.then(pushed(begun(2, 0))).then(bring(1, 1)).then(finish(1))
      .then(pushed(goes(3, 1))).then(bring(2, 1)).then(finish(2))
      .expect(safety and live == { body: 3, turn: 2, past: Set(1), some: Set() })

  /// The same of what a controller signed.
  run staleTest =
    init.then(pushed(waits(2))).then(bring(1, 1)).then(finish(1))
      .then(signs("controller", 2)).then(pushed(goes(3, 0))).then(bring(2, 1)).then(finish(2))
      .then(agree("controller", 2).fail())

  /// The name went to another repository.
  run renamedTest =
    init.then(rename).then(job(1, Theirs, "push", goes(Bad, 0)))
      .then(bring(1, 1).fail())

  /// The old repository goes on under its new name.
  run movedTest =
    init.then(rename).then(pushed(goes(2, 0))).then(bring(1, 1)).then(finish(1))
      .expect(safety and live.body == 2)

  /// A pull request puts the app's stand-in, and nothing else.
  run pullTest =
    init.then(job(1, Ours, "pull", stands(Bad))).then(bring(1, 2)).then(finish(1))
      .expect(safety and live.turn == 0 and placed.length() == 1)
      .then(job(1, Ours, "pull", goes(Bad, 0)))
      .then(bring(2, 2).fail())

  run pullAsPushTest =
    init.then(job(1, Ours, "pull", goes(Bad, 0))).then(bring(1, 1).fail())

  run forkTest =
    init.then(enroll({ ...Pulls, event: "fork" }).fail())

  run pullLiveTest =
    init.then(enroll({ ...Pulls, right: "live" }).fail())

  /// One struck off puts nothing, not even what it had begun to.
  run struckTest =
    init.then(pushed(goes(2, 0))).then(bring(1, 1)).then(strike(1))
      .then(finish(1).fail())

  run struckBeforeTest =
    init.then(pushed(goes(2, 0))).then(strike(1)).then(bring(1, 1).fail())

  /// The one that lies and the one deceived do not make a key count.
  run deceivedTest =
    init.then(see(3, 3)).then(see(4, 3)).then(forge(3, goes(Bad, 0)))
      .expect(safety and not(known(3)))
      .then(bring(1, 1).fail())

  /// A key the service took off the list stops counting before it is
  /// anyone's, whatever the two say.
  run retiredTest =
    init.then(tick).then(see(1, 1)).then(see(2, 1)).then(retire(1))
      .then(see(3, 1)).then(see(4, 1))
      .expect(safety and known(1))
      .then(tick).then(tick).then(see(3, 1)).then(see(4, 1))
      .then(forge(1, goes(Bad, 0)))
      .expect(safety and not(known(1)))
      .then(bring(1, 1).fail())

  /// A new key counts once three saw it, and the old one goes on beside it.
  run newKeyTest =
    init.then(add(2)).then(see(1, 2)).then(see(2, 2)).expect(not(known(2)))
      .then(see(3, 2)).expect(safety and known(1) and known(2))
      .then(job(2, Ours, "push", goes(2, 0))).then(bring(1, 1)).then(finish(1))
      .expect(safety and live.body == 2)

  /// The oldest candidate makes room.
  run crowdedTest =
    init.then(pushed(waits(1))).then(pushed(waits(2))).then(pushed(waits(3)))
      .then(bring(1, 1)).then(finish(1)).then(bring(2, 1)).then(finish(2))
      .then(bring(3, 1)).then(finish(3))
      .expect(safety and candidates == List(2, 3))
}

/// Pushes put candidates, and a controller makes them live.
module n4candidate {
  import publishing(
    F = 1,
    Members = Set(1, 2, 3, 4),
    Corrupt = Set(4),
    Deceived = Set(3),
    Fresh = 2,
    Life = 2,
    Right = "candidate",
    MostCandidates = 2,
    MaxTime = 6,
    MaxKey = 3,
    MostTokens = 5,
    MostTurns = 4
  ).*

  action bring(id: int, p: int): bool = all {
    tokens.exists(t => t.id == id),
    nondet t = oneOf(tokens.filter(t => t.id == id))
    redeem(t, p, t.audience),
  }

  action finish(id: int): bool = all {
    passes.exists(p => p.id == id),
    nondet p = oneOf(passes.filter(p => p.id == id))
    place(p),
  }

  action agree(by: str, body: int): bool = all {
    signatures.exists(s => s.by == by and s.body == body),
    nondet s = oneOf(signatures.filter(s => s.by == by and s.body == body))
    turn(s),
  }

  pure def asks(right: str, body: int): Ask =
    { at: Here, right: right, body: body, turn: 0 }

  run offered =
    init.then(job(1, Ours, "push", asks("candidate", 2))).then(bring(1, 1)).then(finish(1))

  run approvedTest =
    offered.expect(safety and live.body == 1 and candidates == List(2))
      .then(signs("controller", 2)).then(agree("controller", 2))
      .expect(safety and live.body == 2 and candidates == List())

  run notLiveTest =
    init.then(job(1, Ours, "push", asks("live", 2))).then(bring(1, 1).fail())

  /// So it is with one for some people first.
  run firstNeedsAControllerTest =
    offered.then(job(1, Ours, "push", asks("first", 2))).then(bring(2, 1).fail())
  run controllerFirstTest =
    offered.then(signsFor("controller", "first", 2)).then(agree("controller", 2))
      .expect(safety and live.body == 1 and live.some == Set(2) and candidates == List())

  run anyoneTest =
    offered.then(signs("anyone", 2)).then(agree("anyone", 2).fail())

  run expiredTest =
    offered.then(signs("controller", 2)).then(tick).then(tick)
      .then(agree("controller", 2).fail())

  /// What made room for others since is not made live.
  run goneTest =
    offered.then(signs("controller", 2))
      .then(job(1, Ours, "push", asks("candidate", 1))).then(bring(2, 1)).then(finish(2))
      .then(job(1, Ours, "push", asks("candidate", 3))).then(bring(3, 1)).then(finish(3))
      .expect(safety and candidates == List(1, 3))
      .then(agree("controller", 2).fail())
}
