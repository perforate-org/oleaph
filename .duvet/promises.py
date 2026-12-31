"""Holds what docs/ promises against what backs it.

`.duvet/requirements/` lists the promises, in the words of the pages. A proof,
an invariant of a model or a test that backs one quotes it in a comment right
above itself. Duvet finds every quote in its page, and fails if the page says
something else by now. This adds what Duvet does not look at:

- The page has each promise to the letter. Duvet lets one character differ, such
  as a full stop where the sentence goes on by now.
- Each promise is backed, or said not to be (`todo`), and never both.
- What backs it is a theorem, an invariant that the model's `safety` checks,
  or a test.
- It still says what it did when somebody last read it beside the promise.
  `pins.txt` holds a hash of each. Only its own text counts: not what it calls,
  nor how a theorem is proved, nor comments, nor how the lines are broken.

It also writes `docs/promises.md`, the list for readers.

Usage: promises.py [--update], from any directory. Run it as docs/check.sh.
"""

import hashlib
import json
import re
import subprocess
import sys
import tempfile
import tomllib
from collections import defaultdict
from dataclasses import dataclass
from enum import Enum
from pathlib import Path

PAGE = Path("docs/promises.md")
PINS = Path(".duvet/pins.txt")
REQUIREMENTS = Path(".duvet/requirements")
SCHEMA = "https://awslabs.github.io/duvet/v2/"

INTRODUCTION = """\
# What backs the promises

<!-- Written by docs/check.sh --update. Do not edit. -->

These pages promise things. Here is what each promise rests on:

- **Proof**: a computer checked a proof that covers every case. What the proof takes for granted is
  in [`lean`](../lean/README.md).
- **Model**: tools looked for a counterexample in a [model](../specs/README.md) of the protocol,
  with a few nodes and a few steps. The model is not the code.
- **Test**: a test of the code checks examples.
- **Nothing yet**: the promise is what Oleaph is meant to do, and nothing here shows that it does.

A promise can say more than what backs it. The links show what was checked exactly. Only the pages
below are covered so far.
"""


class Strength(Enum):
    """How far what backs a promise reaches, the furthest first."""

    PROOF = "Proof"
    MODEL = "Model"
    TEST = "Test"


@dataclass(frozen=True)
class Backing:
    """A theorem, invariant or test that quotes a promise."""

    strength: Strength
    path: str
    name: str
    text: str

    def pin(self) -> str:
        """The line of `pins.txt` that says what it says."""
        lines = (line.strip() for line in self.text.splitlines())
        code = (line for line in lines if not line.startswith(("//", "--")))
        said = " ".join(" ".join(code).split())
        return f"{hashlib.sha256(said.encode()).hexdigest()[:16]} {self.path} {self.name}"


class Unfit(Exception):
    """A quote that is above nothing that can back a promise."""


def backing(path: str, source: str, line: int) -> Backing:
    """What the quote at `line`, counted from 1, of the file at `path` is above."""
    rest = "\n".join(source.splitlines()[line - 1 :])
    where = f"{path}:{line}"
    # The quotes, comments and attributes between it and the item.
    several = r"[ \t]*#\[\w+\(\n.*?^[ \t]*\)\]\n"
    lead = rf"(?P<lead>(?:{several}|[ \t]*(?://|--|#\[)[^\n]*\n|/--.*?-/\n)*)"

    def item(pattern: str, kind: str) -> re.Match[str]:
        found = re.match(lead + pattern, rest, re.DOTALL | re.MULTILINE)
        if not found:
            raise Unfit(f"{where}: the quote is not right above {kind}")
        return found

    if path.endswith(".lean"):
        # What it states, up to its proof.
        found = item(r"(?P<text>theorem (?P<name>[\w.]+).*?):=\s", "a theorem")
        return Backing(Strength.PROOF, path, found["name"], found["text"])
    if path.endswith(".qnt"):
        # Up to a line that is indented as little: the next definition, or
        # the comment above it. Closing brackets belong to it still.
        found = item(
            r"(?P<text>(?P<indent>[ \t]*)(?:val|def) (?P<name>\w+)\b.*?)(?=^(?P=indent)[^\s)}\]]|^\}|\Z)",
            "a `val` or `def`",
        )
        name = found["name"]
        safety = re.search(
            r"^([ \t]*)val safety\b.*?(?=^\1?[^\s)}\]]|^\}|\Z)", source, re.DOTALL | re.MULTILINE
        )
        if not safety or not re.search(rf"\b{name}\b", safety[0].partition("=")[2]):
            raise Unfit(f"{where}: `safety` does not check `{name}`")
        return Backing(Strength.MODEL, path, name, found["text"])
    if path.endswith("_test.go"):
        found = item(
            r"(?P<text>func (?P<name>Test\w+)\(\w+ \*testing\.T\).*?^\}$)", "a test"
        )
        return Backing(Strength.TEST, path, found["name"], found["text"])
    found = item(
        r"(?P<text>(?P<indent>[ \t]*)(?:async )?fn (?P<name>\w+).*?^(?P=indent)\}$)", "a function"
    )
    if not re.search(r"#\[(?:\w+::)*test\b", found["lead"]):
        raise Unfit(f"{where}: `{found['name']}` is no test")
    if "#[ignore" in found["lead"]:
        raise Unfit(f"{where}: `{found['name']}` is ignored")
    return Backing(Strength.TEST, path, found["name"], found["text"])


@dataclass(frozen=True, order=True)
class Promise:
    """What a page says, by where its words stand there."""

    page: str
    places: tuple[tuple[int, int], ...]


def places(report: dict, source: dict) -> Promise:
    """The words that an annotation of Duvet's is about."""
    page = report["sources"][f"{SCHEMA}sources.json#inline"][source["src"]]["file_name"]
    return Promise(page, tuple((part["start"], part["end"]) for part in source["ranges"]))


def words(promise: Promise) -> str:
    """The promise as its page has it, on one line."""
    page = Path(promise.page).read_bytes()
    start, end = promise.places[0][0], promise.places[-1][1]
    return " ".join(page[start:end].decode().split())


def cell(promise: Promise) -> str:
    """The promise in a table, where a block of code is a span."""
    said = words(promise)
    code = re.fullmatch(r"```\w* (?P<code>[^`]*) ```", said)
    return f"`{code['code']}`" if code else said


def letters(text: str) -> str:
    """All of a text but how it is spaced and broken into lines."""
    return "".join(text.split())


def quoted() -> set[tuple[str, str]]:
    """The page and the letters of each promise as `.duvet/requirements/` has it."""
    specs = (
        spec
        for path in REQUIREMENTS.glob("*.toml")
        for spec in tomllib.loads(path.read_text()).get("spec", [])
    )
    return {(spec["target"].partition("#")[0], letters(spec["quote"])) for spec in specs}


def row(promise: Promise, backed: list[Backing], reason: str | None) -> str:
    """The line of the table for a promise."""
    order = list(Strength)
    backed = sorted(backed, key=lambda by: (order.index(by.strength), by.path, by.name))
    shown = [f"{by.strength.value}: [`{by.name}`](../{by.path})" for by in backed]
    # A promise may be the row of a table itself.
    promised = cell(promise).replace("|", r"\|")
    return f"| {promised} | {'; '.join(shown) or f'**Nothing yet.** {reason}'} |"


def title(page: str) -> str:
    """The heading of a page."""
    return Path(page).read_text().splitlines()[0].removeprefix("# ")


class Quotes:
    """Every promise, with what quotes it."""

    def __init__(self, report: dict) -> None:
        annotations = report["annotations"]
        self.linked = report["sources"][f"{SCHEMA}sources.json#linked"]
        promised = annotations[f"{SCHEMA}annotations.json#requirement"].values()
        self.promises = sorted({places(report, promise["origin"]) for promise in promised})
        self.backed: dict[Promise, list[Backing]] = defaultdict(list)
        self.reasons: dict[Promise, str] = {}
        self.wrong: list[str] = []
        for cite in annotations.get(f"{SCHEMA}annotations.json#cite", {}).values():
            self.take(cite, places(report, cite["target"]))
        known = quoted()
        for promise in self.promises:
            self.weigh(promise)
            if (promise.page, letters(words(promise))) not in known:
                differs = "is not to the letter what .duvet/requirements/ has"
                self.wrong.append(f"{promise.page}: {words(promise)}: {differs}")

    def take(self, cite: dict, promise: Promise) -> None:
        """Files a quote under its promise."""
        path = self.linked[cite["source"]["src"]]["file_name"]
        line = cite["source"]["line"]
        if promise not in self.promises:
            whole = "quotes no whole promise of .duvet/requirements/"
            self.wrong.append(f"{path}:{line}: {whole}: {words(promise)}")
        elif cite["type"] == "TODO":
            self.reasons[promise] = cite.get("comment", "")
        else:
            try:
                self.backed[promise].append(backing(path, Path(path).read_text(), line))
            except Unfit as unfit:
                self.wrong.append(str(unfit))

    def weigh(self, promise: Promise) -> None:
        """Whether a promise is either backed or said not to be."""
        says = f"{promise.page}: {words(promise)}"
        if promise in self.backed and promise in self.reasons:
            self.wrong.append(f"{says}: is backed by now, so take its `todo` out")
        if promise not in self.backed and not self.reasons.get(promise):
            self.wrong.append(f"{says}: is backed by nothing, and no `todo` says why")

    def listed(self) -> str:
        """The page for readers."""
        text = INTRODUCTION
        for page in sorted({promise.page for promise in self.promises}):
            head = f"## [{title(page)}]({Path(page).name})"
            text += f"\n{head}\n\n| Promise | Backed by |\n| --- | --- |\n"
            for promise in self.promises:
                if promise.page == page:
                    backed = self.backed.get(promise, [])
                    text += row(promise, backed, self.reasons.get(promise)) + "\n"
        return text

    def pins(self) -> str:
        """What `pins.txt` is to say."""
        pins = {by.pin() for backed in self.backed.values() for by in backed}
        return "\n".join(sorted(pins, key=lambda pin: pin.split()[1:])) + "\n"


def moved(pins: str) -> list[str]:
    """What backs a promise and does not say what it did."""
    before = (
        dict(reversed(line.split(" ", 1)) for line in PINS.read_text().splitlines())
        if PINS.exists()
        else {}
    )
    after = dict(reversed(line.split(" ", 1)) for line in pins.splitlines())
    changed = [
        f"{by}: changed since it was last read beside its promise"
        for by in after
        if before.get(by, after[by]) != after[by]
    ]
    new = [f"{by}: backs a promise as of now" for by in after.keys() - before.keys()]
    gone = [f"{by}: backs no promise any more" for by in before.keys() - after.keys()]
    return changed + sorted(new) + sorted(gone)


def main(update: bool) -> int:
    """Checks the promises, or writes down what they rest on now."""
    with tempfile.TemporaryDirectory() as scratch:
        path = Path(scratch) / "report.json"
        ran = subprocess.run(["duvet", "report", "--json-v2", path], capture_output=True, text=True)
        if ran.returncode:
            print(ran.stderr, end="", file=sys.stderr)
            print(
                "If a page says otherwise now, see that what backs it does too, and quote it.",
                file=sys.stderr,
            )
            return 1
        quotes = Quotes(json.loads(path.read_text()))
    if quotes.wrong:
        print("\n".join(quotes.wrong), file=sys.stderr)
        return 1
    listed, pins = quotes.listed(), quotes.pins()
    if update:
        PAGE.write_text(listed)
        PINS.write_text(pins)
        return 0
    stale = moved(pins)
    if not stale and (not PAGE.exists() or PAGE.read_text() != listed):
        stale = [f"{PAGE}: is not what the quotes say"]
    if stale:
        advice = "Read each beside its promise. If the promise holds, run docs/check.sh --update."
        print("\n".join([*stale, advice]), file=sys.stderr)
    return 1 if stale else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:] == ["--update"]))
