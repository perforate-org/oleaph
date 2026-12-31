"""Keys and values: the players of a game, and their scores."""

import asyncio
from dataclasses import dataclass, replace
from datetime import timedelta

from oleaph import Batch, Map, Space, Transaction, errors, t

from cluster import join


@dataclass
class Player:
    """One who plays."""

    name: str
    level: int


# A map has a name, and types for its keys and its values. A key may be a
# tuple: scores lie by their season, and in it by their points.
players = Map("players", t.text, t.json(Player))
coins = Map("coins", t.text, t.i64)
claims = Map("claims", t.text, t.bool)
scores = Map("scores", t.tuple(t.u32, t.u32, t.text), t.bool)


def level_up(player: Player | None) -> Player | None:
    """The player a level up, if there is one."""
    return player and replace(player, level=player.level + 1)


PRICE = 50


async def pay(tx: Transaction) -> None:
    """Hands ``PRICE`` coins from Alice to Bob."""
    alice, bob = await tx.get_many(coins, ["alice", "bob"])
    if (alice or 0) < PRICE:
        raise ValueError("not enough coins")
    tx.put(coins, "alice", (alice or 0) - PRICE)
    tx.put(coins, "bob", (bob or 0) + PRICE)


async def claim_bonus(db: Space) -> None:
    """Gives Alice the bonus of the day, unless it was claimed."""
    try:
        await db.insert(claims, "alice", True, expires_in=timedelta(days=1))
        print("here is the bonus of the day")
    except errors.AlreadyExistsError as error:
        print(f"no more bonus today: {error.code}")


async def main() -> None:
    async with join() as cluster:
        db = await cluster.space("default")

        # Write a value, and read it back.
        await db.put(players, "alice", Player("Alice", 1))
        if alice := await db.get(players, "alice"):
            print(f"{alice.name} is at level {alice.level}")

        # Change a value by what it is. If another write comes between, this
        # runs again.
        await db.update(players, "alice", level_up)
        if alice := await db.get(players, "alice"):
            print(f"now at level {alice.level}")

        # Add to a number where it is kept, but never below a least.
        await db.put(coins, "alice", 100)
        print(f"{await db.add(coins, 'alice', -30, min=0)} coins left")
        try:
            await db.add(coins, "alice", -500, min=0)
        except errors.OleaphError as error:
            print(f"not enough coins: {error.code}")

        # A bonus once a day: the claim is gone after a day, and there is room
        # for the next.
        await db.delete(claims, "alice")  # as if a day had passed since the last run
        await claim_bonus(db)
        await claim_bonus(db)

        # Several writes, all or none.
        await db.write(
            Batch()
            .put(scores, (1, 120, "alice"), True)
            .put(scores, (1, 300, "bob"), True)
            .put(scores, (1, 210, "carol"), True)
            .put(scores, (2, 999, "dave"), True)
        )

        # The best two of season 1: entries come in the order of their keys.
        best = await db.range(scores, prefix=(1,), reverse=True, limit=2)
        for (_, points, name), _ in best:
            print(f"{name}: {points}")

        # Pay: reads and writes of several keys, as one. If another write comes
        # between, this runs again; if it raises, nothing is written.
        await db.put(coins, "bob", 5)
        await db.transact(pay)
        alice, bob = await db.get_many(coins, ["alice", "bob"])
        print(f"alice has {alice}, bob {bob}")


asyncio.run(main())
