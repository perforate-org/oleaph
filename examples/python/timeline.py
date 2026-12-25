"""Dates and times: posts of the last week, the newest first."""

import asyncio
from dataclasses import dataclass
from datetime import UTC, date, datetime, timedelta
from zoneinfo import ZoneInfo

from cluster import join

POSTS = [
    ("Hello", datetime(2026, 12, 1, 9, 0, tzinfo=UTC)),
    ("Winter is here", datetime(2026, 12, 21, 7, 30, tzinfo=UTC)),
    ("Happy holidays", datetime(2026, 12, 24, 15, 0, tzinfo=UTC)),
]


@dataclass
class Post:
    text: str
    at: datetime


@dataclass
class Author:
    name: str
    joined: date


async def main() -> None:
    async with join() as cluster:
        db = await cluster.namespace("default")

        # What an earlier run left.
        await db.gql("MATCH (a:Author) DETACH DELETE a")
        await db.gql("MATCH (p:Post) DETACH DELETE p")

        # With an index by time at each author, the newest posts are found
        # without reading the older ones.
        await db.gql(
            """CREATE INDEX newest IF NOT EXISTS
               FOR (a)-[p:POSTED]->() ON (a, p.at)"""
        )

        # Dates and times are Python's own `date` and `datetime`.
        await db.gql(
            "INSERT (:Author {name: $name, joined: $joined})",
            name="Alice",
            joined=date(2026, 2, 28),
        )
        for text, at in POSTS:
            await db.gql(
                """MATCH (a:Author {name: $name})
                   INSERT (a)-[:POSTED {at: $at}]->(:Post {text: $text})""",
                name="Alice",
                text=text,
                at=at,
            )

        # A program would ask datetime.now(UTC).
        now = datetime(2026, 12, 25, tzinfo=UTC)
        posts = await db.gql(
            """MATCH (a:Author {name: $name})-[p:POSTED]->(post:Post)
               WHERE p.at >= $since
               RETURN post.text AS text, p.at AS at ORDER BY at DESC LIMIT 10""",
            name="Alice",
            since=now - timedelta(days=7),
        )
        for post in posts.into(Post):
            # The database keeps the moment. Which day that is depends on
            # where one is.
            there = post.at.astimezone(ZoneInfo("Asia/Tokyo"))
            print(f"{there:%Y-%m-%d %H:%M:%S} {post.text}")

        authors = await db.gql(
            "MATCH (a:Author) RETURN a.name AS name, a.joined AS joined"
        )
        for author in authors.into(Author):
            year = author.joined.replace(year=author.joined.year + 1)
            print(f"{author.name} joined on {author.joined}, first anniversary {year}")


asyncio.run(main())
