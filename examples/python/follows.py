"""A graph: people, whom they follow, and whom they may want to."""

import asyncio
from dataclasses import dataclass

from cluster import join


@dataclass
class Followed:
    name: str
    since: int


@dataclass
class Suggested:
    name: str
    friends: int


async def main() -> None:
    async with join() as cluster:
        db = await cluster.namespace("default")
        graph = db.graph

        # What an earlier run left.
        await db.gql("MATCH (p:Person) DETACH DELETE p")

        # Nodes have labels and properties. An edge leads from one to another.
        alice = await graph.add_node(["Person"], {"name": "Alice"})
        bob = await graph.add_node(["Person"], {"name": "Bob"})
        carol = await graph.add_node(["Person"], {"name": "Carol"})
        dave = await graph.add_node(["Person"], {"name": "Dave"})
        await graph.add_edge(alice, bob, "FOLLOWS", {"since": 2020})
        await graph.add_edge(alice, carol, "FOLLOWS", {"since": 2024})
        await graph.add_edge(bob, dave, "FOLLOWS", {"since": 2021})
        await graph.add_edge(carol, dave, "FOLLOWS", {"since": 2025})

        # Step by step from a node.
        print(f"Alice follows {await graph.degree(alice, 'FOLLOWS')}")

        # Or by a query in GQL. What comes from outside is a parameter, never
        # a part of the query's text.
        followed = await db.gql(
            """MATCH (:Person {name: $name})-[f:FOLLOWS]->(p:Person)
               RETURN p.name AS name, f.since AS since ORDER BY since""",
            name="Alice",
        )
        # `into` checks the columns, and makes each row a dataclass.
        for one in followed.into(Followed):
            print(f"{one.name}, since {one.since}")

        # Whom those she follows follow, and how many of them do.
        suggested = await db.gql(
            """MATCH (:Person {name: $name})-[:FOLLOWS]->(friend)
                     -[:FOLLOWS]->(p:Person)
               RETURN p.name AS name, count(friend) AS friends
               ORDER BY friends DESC""",
            name="Alice",
        )
        for one in suggested.into(Suggested):
            print(f"maybe {one.name}: followed by {one.friends}")

        # Queries change the graph too, each making all of its changes or none.
        await db.gql(
            """MATCH (a:Person {name: $follower}), (b:Person {name: $followed})
               INSERT (a)-[:FOLLOWS {since: 2026}]->(b)""",
            follower="Alice",
            followed="Dave",
        )
        print(f"Alice follows {await graph.degree(alice, 'FOLLOWS')}")


asyncio.run(main())
