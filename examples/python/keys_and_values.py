"""Keys and values: the players of a game, and their scores."""

import asyncio
from typing import Any

from oleaph import Batch, Map, errors, t

from cluster import join

# A map has a name, and types for its keys and its values. A key may be a
# tuple: scores lie by their season, and in it by their points.
players = Map("players", t.text, t.json)
coins = Map("coins", t.text, t.i64)
scores = Map("scores", t.tuple(t.u32, t.u32, t.text), t.bool)


def level_up(player: Any) -> Any:
    """The player a level up, if there is one."""
    return player and {**player, "level": player["level"] + 1}


async def main() -> None:
    async with join() as cluster:
        db = await cluster.namespace("default")

        # Write a value, and read it back.
        await db.put(players, "alice", {"name": "Alice", "level": 1})
        if alice := await db.get(players, "alice"):
            print(f"{alice['name']} is at level {alice['level']}")

        # Change a value by what it is. If another write comes between, this
        # runs again.
        await db.update(players, "alice", level_up)
        if alice := await db.get(players, "alice"):
            print(f"now at level {alice['level']}")

        # Add to a number where it is kept, but never below a least.
        await db.put(coins, "alice", 100)
        print(f"{await db.add(coins, 'alice', -30, min=0)} coins left")
        try:
            await db.add(coins, "alice", -500, min=0)
        except errors.OleaphError as error:
            print(f"not enough coins: {error.code}")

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


asyncio.run(main())
