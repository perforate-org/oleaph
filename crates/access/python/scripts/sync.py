"""Makes ``oleaph/sync`` out of the client for programs with an event loop.

One source is both: this takes ``async`` and ``await`` out of it. What the two do
in ways of their own is ``_await.py`` and ``_connect.py``, which are written by
hand on both sides.

    uv run python scripts/sync.py          # writes the modules
    uv run python scripts/sync.py --check  # fails if they are not as written
"""

import re
import subprocess
import sys
import tempfile
from pathlib import Path

_PACKAGE = Path(__file__).parent.parent / "oleaph"
_SYNC = _PACKAGE / "sync"

_MADE = (
    "_again.py",
    "_asking.py",
    "_native.pyi",
    "cached.py",
    "client.py",
    "graph.py",
    "live.py",
    "stream.py",
    "transaction.py",
)
"""The modules that are made."""

_OWN = {Path(name).stem for name in _MADE} | {"_await"}
"""Those that a module here imports from beside itself."""

_WORDS = {
    "async ": "",
    "await ": "",
    "AsyncGenerator": "Generator",
    "AsyncIterator": "Iterator",
    "__aenter__": "__enter__",
    "__aexit__": "__exit__",
    "__aiter__": "__iter__",
    "asyncio.timeout": "oleaph.sync.timeout",
    "oleaph.Transaction": "oleaph.sync.Transaction",
}

_SAID = {
    "client.py": {
        """used on the event loop
    it was joined on.""": """which its
    threads may share.""",
        """ It may be a
        coroutine function.""": "",
    },
    "transaction.py": {
        """

        Reads asked for together, as by ``asyncio.gather``, take one round trip.
""": """

        Each call is a round trip: :meth:`get_many` takes one for many keys.
""",
    },
}
"""What is said of a program with an event loop alone, and what here instead."""


def _unwrapped(text: str, name: str) -> str:
    """``text`` with ``X`` for each ``name[X]``, and for each ``X | name[X]``."""
    while (at := text.find(f"{name}[")) >= 0:
        start = at + len(name) + 1
        depth, end = 1, start
        while depth:
            depth += {"[": 1, "]": -1}.get(text[end], 0)
            end += 1
        inner = text[start : end - 1]
        alike = f"{inner} | "
        before = text[:at].removesuffix(alike)
        text = before + inner + text[end:]
    return text


def _imported(found: re.Match[str]) -> str:
    """The import ``found``, as of a module one folder further down."""
    indent, module, names = found.groups()
    if module:
        whose = "" if module in _OWN else "oleaph"
        return f"{indent}from {whose}.{module} import {names}"
    apart: dict[str, list[str]] = {}
    for name in names.split(", "):
        apart.setdefault("." if name in _OWN else "oleaph", []).append(name)
    return "\n".join(
        f"{indent}from {at} import {', '.join(of)}" for at, of in apart.items()
    )


def _made(name: str) -> str:
    """The module ``name`` without an event loop."""
    text = (_PACKAGE / name).read_text(encoding="utf-8")
    for said, here in _SAID.get(name, {}).items():
        if said not in text:
            raise SystemExit(f"{name} no longer says {said!r}: change scripts/sync.py")
        text = text.replace(said, here)
    if name == "_native.pyi":
        text = re.sub(r"def connect\(.*?\.\.\.\n", "", text, count=1, flags=re.DOTALL)
        text = text.replace("def connect_now(", "def connect(")
        text = re.sub(r"\A(#.*\n)+", "", text)
    for word, here in _WORDS.items():
        text = re.sub(rf"\b{re.escape(word)}", here, text)
    text = _unwrapped(_unwrapped(text, "Awaitable"), "Future")
    text = re.sub(r"(?m)^( *)from \.(\w*) import (.+)$", _imported, text)
    comment = f"# Made of ../{name} by scripts/sync.py: change that one.\n"
    return comment + text


def _write(folder: Path) -> None:
    """Writes the modules to ``folder``, laid out as all of the package is."""
    folder.mkdir(parents=True, exist_ok=True)
    paths = [folder / name for name in _MADE]
    for path in paths:
        path.write_text(_made(path.name), encoding="utf-8", newline="\n")
    config = ("--quiet", "--config", str(_PACKAGE.parent / "pyproject.toml"))
    for tidy in (
        ("check", "--fix", "--unsafe-fixes", "--select", "F401,I,UP028"),
        ("format",),
    ):
        subprocess.run(["ruff", *tidy, *config, *paths], check=True)  # noqa: S603, S607


def main() -> None:
    """Writes the modules, or checks them."""
    if "--check" not in sys.argv:
        _write(_SYNC)
        return
    with tempfile.TemporaryDirectory(dir=_PACKAGE.parent) as room:
        _write(Path(room) / "oleaph" / "sync")
        for name in _MADE:
            made = (Path(room) / "oleaph" / "sync" / name).read_text(encoding="utf-8")
            if made != (_SYNC / name).read_text(encoding="utf-8"):
                raise SystemExit(f"oleaph/sync/{name} is old: run scripts/sync.py")


if __name__ == "__main__":
    main()
