"""The client for programs without an event loop.

It is made of the one with, whose tests are the others: these run each of its
modules, and what it has of its own.
"""

import os
import signal
import threading
import time
from collections.abc import Generator
from concurrent.futures import ThreadPoolExecutor
from contextlib import contextmanager
from typing import Any, cast

import pytest

import oleaph
import oleaph.sync
from oleaph import Batch, Map, Step, principal_of, t

from .node import Node

accounts = Map("sync-accounts", t.text, t.i64)
vaults = Map("sync-vaults", t.text, t.i64)

both = pytest.mark.parametrize("name", ["default", "ledger"])


@contextmanager
def opened(node: Node, name: str = "default") -> Generator[oleaph.sync.Space]:
    given = {"key_dir": node.client, "charters": [node.charter]}
    with oleaph.sync.connect(node.url, **cast("Any", given)) as cluster:
        yield cluster.space(name)


@both
def test_maps_are_read_and_written(node: Node, name: str) -> None:
    with opened(node, name) as db:
        db.put(accounts, "alice", 1)
        assert db.get(accounts, "alice") == 1
        with pytest.raises(oleaph.errors.AlreadyExistsError):
            db.insert(accounts, "alice", 2)
        assert db.add(accounts, "alice", 4) == 5
        assert db.update(accounts, "alice", lambda held: (held or 0) * 2) == 10
        db.write(Batch().put(accounts, "bob", 3).put(vaults, "bob", 4))
        assert db.get_many(accounts, ["bob", "carol"]) == [3, None]
        assert db.range(accounts, lt="b") == [("alice", 10)]
        assert list(db.scan(accounts)) == [("alice", 10), ("bob", 3)]
        db.update(accounts, "bob", lambda _: oleaph.DELETE)
        assert db.get(accounts, "bob") is None


@both
def test_transfers_that_threads_make_at_once_lose_nothing(
    node: Node, name: str
) -> None:
    def pay(tx: oleaph.sync.Transaction) -> int:
        source, target = tx.get(accounts, "dave"), tx.get(vaults, "dave")
        tx.put(accounts, "dave", (source or 0) - 10)
        tx.put(vaults, "dave", (target or 0) + 10)
        assert tx.get(vaults, "dave") == (target or 0) + 10
        return (target or 0) + 10

    with opened(node, name) as db, ThreadPoolExecutor(5) as threads:
        db.put(accounts, "dave", 100)
        paid = [threads.submit(db.transact, pay) for _ in range(5)]
        assert sorted(one.result() for one in paid) == [10, 20, 30, 40, 50]
        assert db.get(accounts, "dave") == 50


def test_a_function_that_is_async_is_refused(node: Node) -> None:
    async def pay(tx: oleaph.sync.Transaction) -> None:
        tx.put(accounts, "erin", 1)

    async def one(_: int | None) -> int:
        return 1

    with opened(node) as db:
        with pytest.raises(TypeError, match=r"use oleaph\.connect"):
            _ = db.transact(pay)
        with pytest.raises(TypeError, match=r"use oleaph\.connect"):
            db.update(accounts, "erin", cast("Any", one))
        assert db.get(accounts, "erin") is None


def test_the_graph_and_queries_over_it(node: Node) -> None:
    with opened(node) as db:
        alice = db.graph.add_node(["SyncPerson"], {"name": "Alice"})
        bob = db.graph.add_node(["SyncPerson"], {"name": "Bob"}, near=[alice])
        db.graph.add_edge(alice, bob, "SYNC_FOLLOWS")
        assert db.graph.neighbors(alice) == [bob]
        assert db.graph.traverse([alice], [Step("SYNC_FOLLOWS")]) == [bob]
        assert db.graph.snapshot().degree(alice) == 1

        def rename(tx: oleaph.sync.Transaction) -> None:
            tx.graph.set_properties(bob, {"name": "Rob"})
            tx.gql("INSERT (:SyncPerson {name: 'Carol'})")

        db.transact(rename)
        query = "MATCH (p:SyncPerson) RETURN p.name AS name ORDER BY name"
        names = [{"name": "Alice"}, {"name": "Carol"}, {"name": "Rob"}]
        assert db.gql(query).rows == names
        assert list(db.stream.gql(query)) == names
        of_one = db.for_user(principal_of("1")).gql("RETURN 1 AS one")
        assert of_one.rows == [{"one": 1}]


@both
def test_answers_keep_up_and_copies_go(node: Node, name: str) -> None:
    with opened(node, name) as db, opened(node, name) as elsewhere:
        told: list[int | None] = []
        for held in db.live.get(accounts, "frank"):
            told.append(held)
            if held == 2:
                break
            assert db.cached.get(accounts, "frank") == held
            elsewhere.put(accounts, "frank", (held or 0) + 1)
        assert told == [None, 1, 2]


def test_a_timeout_is_for_the_calls_within(node: Node) -> None:
    with opened(node) as db:
        changes = iter(db.live.get(accounts, "nobody"))
        assert next(changes) is None
        began = time.monotonic()
        with oleaph.sync.timeout(0.3):
            with oleaph.sync.timeout(60):
                db.get(accounts, "nobody")
            with pytest.raises(TimeoutError):
                next(changes)
        assert 0.3 <= time.monotonic() - began < 5
        with pytest.raises(TimeoutError), oleaph.sync.timeout(0):
            db.get(accounts, "nobody")
        assert db.get(accounts, "nobody") is None
    with pytest.raises(ValueError, match="a timeout"):
        oleaph.sync.timeout(-1)


@pytest.mark.skipif(os.name == "nt", reason="os.kill ends a process there")
def test_ctrl_c_ends_the_wait(node: Node) -> None:
    with opened(node) as db:
        changes = iter(db.live.get(accounts, "nobody"))
        assert next(changes) is None
        interrupt = threading.Timer(0.2, os.kill, (os.getpid(), signal.SIGINT))
        interrupt.start()
        with pytest.raises(KeyboardInterrupt):
            next(changes)
        interrupt.join()
        assert db.get(accounts, "nobody") is None
