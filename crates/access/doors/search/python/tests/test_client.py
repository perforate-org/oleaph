import json
import os
import re
import subprocess
import threading
from collections.abc import Iterator
from http.server import BaseHTTPRequestHandler, HTTPServer
from pathlib import Path
from typing import NamedTuple

import pytest

from oleaph_search import Search, SearchError, literal, narrow_key

ROOT = Path(__file__).parents[6]
OLEAPH = os.environ.get("OLEAPH_BIN", str(ROOT / "target/debug/oleaph"))


class Server(NamedTuple):
    url: str
    key: str

    def shown(self, key: str) -> Search:
        return Search(self.url, key=key)


@pytest.fixture(scope="module")
def server(tmp_path_factory: pytest.TempPathFactory) -> Iterator[Server]:
    at = tmp_path_factory.mktemp("search")
    args = ["search", "--dir", str(at / "data"), "--listen", "127.0.0.1:0"]
    args += ["--admin-key", str(at / "key")]
    with subprocess.Popen(
        [OLEAPH, *args], stdout=subprocess.PIPE, text=True
    ) as process:
        assert process.stdout is not None
        try:
            found = re.search(r"http://[\d.:]+", process.stdout.readline())
            assert found is not None
            yield Server(found[0], (at / "key").read_text().strip())
        finally:
            process.kill()


def test_documents_are_put_read_searched_for_and_removed(server: Server) -> None:
    search = server.shown(server.key)
    goods = search.index("goods")
    shirt = {"id": 1, "name": "linen shirt", "price": 9800, "shop": "it's"}
    coat = {"id": 2, "name": "wool coat", "price": 30000, "shop": "b"}
    assert goods.put([shirt, coat]) == "searchable"
    assert goods.get(1) == shirt
    assert goods.get("a/b") is None
    assert search.indexes() == ["goods"]

    condition = f"shop IN {literal(["it's", 'c'])} AND price < {literal(10000)}"
    found = goods.search("shirt", filter=condition, facets=["price"], highlight=["*"])
    (hit,) = found["hits"]
    assert (found["total"], hit["document"]) == (1, shirt)
    assert hit.get("highlight", {})["name"] == "linen <mark>shirt</mark>"
    price = {
        "values": [{"value": 9800, "count": 1}],
        "distinct": 1,
        "min": 9800,
        "max": 9800,
    }
    assert found.get("facets") == {"price": price}
    assert [hit["id"] for hit in goods.search(sort=["price:desc"])["hits"]] == [
        "2",
        "1",
    ]
    both = search.search(
        [{"index": "goods", "q": "coat"}, {"index": "goods", "limit": 0}]
    )
    assert [len(one["hits"]) for one in both] == [1, 0]

    assert goods.delete([1]) == "searchable"
    assert goods.search()["total"] == 1
    assert goods.drop() == "searchable"
    assert search.indexes() == []


def test_what_cannot_be_done_is_told(server: Server) -> None:
    with pytest.raises(SearchError, match="none") as missing:
        server.shown(server.key).index("none").search()
    assert missing.value.status == 404
    with pytest.raises(SearchError) as barred:
        Search(server.url).index("none").get(1)
    assert barred.value.status == 401
    with pytest.raises(ValueError, match="address"):
        Search("127.0.0.1:7700")


def test_keys_are_made_narrowed_and_ended(server: Server) -> None:
    search = server.shown(server.key)
    orders = [{"id": 1, "of": "a", "to": "x"}, {"id": 2, "of": "a", "to": "y"}]
    search.index("orders").put([*orders, {"id": 3, "of": "b", "to": "x"}])
    made = search.make_key(name="page", rights=["search"], indexes=["orders"])
    assert search.keys() == [{part: made[part] for part in made if part != "key"}]

    once = narrow_key(made["key"], filter=f"of = {literal('a')}")
    twice = narrow_key(once, filter="\"to\" = 'x'", expires=4_000_000_000)
    totals = [
        server.shown(key).index("orders").search()["total"]
        for key in (made["key"], once, twice)
    ]
    assert totals == [3, 2, 1]
    search.delete_key(made["id"])
    with pytest.raises(SearchError):
        server.shown(twice).index("orders").search()
    with pytest.raises(ValueError, match="key"):
        narrow_key("none")


def test_a_filters_values_stay_values() -> None:
    assert literal("x' OR b = 'y") == "'x'' OR b = ''y'"
    assert literal([1.5, 2, True, None]) == "(1.5, 2, TRUE, NULL)"
    with pytest.raises(ValueError, match="nan"):
        literal(float("nan"))


class _Closing(BaseHTTPRequestHandler):
    """Says that it keeps the connection, and closes it."""

    protocol_version = "HTTP/1.1"

    def do_GET(self) -> None:
        body = json.dumps({"indexes": [{"name": "a"}]}).encode()
        self.send_response(502 if self.path.startswith("/bad") else 200)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)
        self.close_connection = True


def test_a_connection_that_was_closed_is_made_again() -> None:
    with HTTPServer(("127.0.0.1", 0), _Closing) as server:
        threading.Thread(target=server.serve_forever, daemon=True).start()
        url = f"http://127.0.0.1:{server.server_port}"
        search = Search(url)
        assert [search.indexes() for _ in range(3)] == [["a"]] * 3
        with pytest.raises(SearchError, match="answered 502"):
            Search(f"{url}/bad/").indexes()
        server.shutdown()
