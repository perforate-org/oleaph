"""What docs/check.sh notices, on a tree of its own with one of each kind."""

import contextlib
import io
import os
import re
import tempfile
import unittest
from pathlib import Path

import promises

# As in this repository, but the tree has one page only.
CONFIG = re.sub(
    r'\[\[specification\]\]\nsource = "docs/(?!bft\.md").*"\n\n',
    "",
    (Path(__file__).parent / "config.toml").read_text(),
)

TREE = {
    ".duvet/config.toml": CONFIG,
    ".duvet/requirements/bft.toml": """\
[[spec]]
target = "docs/bft.md#keys"
quote = "A key is for one epoch."

[[spec]]
target = "docs/bft.md#keys"
quote = "Nobody waits."

[[todo]]
target = "docs/bft.md#keys"
quote = "Nobody waits."
reason = "Not proved."
""",
    "docs/bft.md": "# Keys\n\nA key is for\none epoch. Nobody waits.\n",
    "lean/Dag/Theorems.lean": """\
--= docs/bft.md#keys
--# A key is for one epoch.
/-- Stated
at length. -/
theorem once (n : Nat) :
    n = n := by
  rfl
""",
    "specs/keys/keys.qnt": """\
module keys {
  //= docs/bft.md#keys
  //# A key is for one epoch.
  /// Said in full.
  val once: bool = keys.forall(k =>
    k.epochs == 1
  )

  val twice: bool = true

  val safety: bool = and {
    once,
  }
}
""",
    "crates/keys/src/lib.rs": """\
mod tests {
    //= docs/bft.md#keys
    //# A key is for one epoch.
    #[test]
    #[expect(
        lint,
        reason = "said over several lines"
    )]
    fn a_key_is_used_once() {
        // Said again.
        assert!(true);
    }
}
""",
    "crates/procedures/go/keys_test.go": """\
package keys

// = docs/bft.md#keys
// # A key is for one epoch.
//
// Said again.
func TestAKeyIsUsedOnce(t *testing.T) {
	t.Log("once")
}
""",
}
LEAN, QUINT, RUST, GO = list(TREE)[3:]


class Notices(unittest.TestCase):
    def setUp(self):
        tree = tempfile.TemporaryDirectory()
        self.addCleanup(tree.cleanup)
        self.addCleanup(os.chdir, os.getcwd())
        os.chdir(tree.name)
        for path, text in TREE.items():
            Path(path).parent.mkdir(parents=True, exist_ok=True)
            Path(path).write_text(text)
        self.assertEqual(self.run_with(update=True), "")

    def run_with(self, update=False):
        """What it says is wrong, or nothing if all is well."""
        said = io.StringIO()
        with contextlib.redirect_stderr(said):
            failed = promises.main(update)
        self.assertEqual(bool(failed), bool(said.getvalue()))
        return said.getvalue()

    def after(self, path, old, new, update=False):
        """What it says once `old` is `new` in the file at `path`."""
        text = Path(path).read_text()
        self.assertIn(old, text)
        Path(path).write_text(text.replace(old, new))
        return self.run_with(update)

    def test_all_is_well(self):
        self.assertEqual(self.run_with(), "")
        listed = promises.PAGE.read_text()
        self.assertIn(
            "| A key is for one epoch. | Proof: [`once`](../lean/Dag/Theorems.lean)"
            "; Model: [`once`](../specs/keys/keys.qnt)"
            "; Test: [`a_key_is_used_once`](../crates/keys/src/lib.rs)"
            "; Test: [`TestAKeyIsUsedOnce`](../crates/procedures/go/keys_test.go) |",
            listed,
        )
        self.assertIn("| Nobody waits. | **Nothing yet.** Not proved. |", listed)

    def test_a_block_of_code_is_listed_once_as_a_span(self):
        block = "```text\nMAY\nwait\n```\n"
        page = Path("docs/bft.md")
        page.write_text(page.read_text() + "\n" + block)
        spec = f'\n[[spec]]\ntarget = "docs/bft.md#keys"\nquote = """\n{block}"""\n'
        todo = spec.replace("spec", "todo") + 'reason = "Not proved."\n'
        with Path(".duvet/requirements/bft.toml").open("a") as promised:
            promised.write(spec * 2 + todo)
        self.assertEqual(self.run_with(update=True), "")
        self.assertEqual(Path("docs/promises.md").read_text().count("| `MAY wait` |"), 1)

    def test_the_row_of_a_table_is_listed_as_one_cell(self):
        page = Path("docs/bft.md")
        page.write_text(page.read_text() + "\n| keys | at most |\n| --- | --- |\n| one | 7 |\n")
        spec = '\n[[spec]]\ntarget = "docs/bft.md#keys"\nquote = "| one | 7 |"\n'
        todo = spec.replace("spec", "todo") + 'reason = "Not proved."\n'
        with Path(".duvet/requirements/bft.toml").open("a") as promised:
            promised.write(spec + todo)
        self.assertEqual(self.run_with(update=True), "")
        listed = Path("docs/promises.md").read_text()
        self.assertIn("| \\| one \\| 7 \\| | **Nothing yet.** Not proved. |", listed)

    def test_a_page_that_says_something_else(self):
        self.assertIn("could not find text", self.after("docs/bft.md", "one epoch", "two epochs"))

    def test_a_page_where_one_character_differs(self):
        for old, new in [("Nobody waits.", "Nobody waits, as a rule."), ("one epoch", "one epoth")]:
            with self.subTest(new):
                # Duvet finds the quote still, and an update does not put up with it either.
                self.assertIn("to the letter", self.after("docs/bft.md", old, new, update=True))

    def test_what_backs_a_promise_says_something_else(self):
        for path, old, new in [
            (LEAN, "n = n", "n = n ∨ True"),
            (QUINT, "k.epochs == 1", "true"),
            (RUST, "assert!(true)", "assert!(1 == 1)"),
            (GO, 't.Log("once")', "t.Fail()"),
        ]:
            with self.subTest(path):
                self.assertIn(f"{path} ", self.after(path, old, new))
                self.assertEqual(self.run_with(update=True), "")
                self.assertEqual(self.run_with(), "")

    def test_what_says_the_same_in_other_lines_or_comments_or_by_another_proof(self):
        for path, old, new in [
            ("docs/bft.md", "for\none", "for one"),
            (LEAN, "  rfl", "  simp"),
            (QUINT, "keys.forall(k =>\n    k", "keys.forall(k => k"),
            (QUINT, "twice: bool = true", "twice: bool = false"),
            (RUST, "// Said again.", "// Said anew."),
            (GO, "// Said again.", "// Said anew."),
        ]:
            with self.subTest(path, new=new):
                self.assertEqual(self.after(path, old, new), "")

    def test_a_quote_that_is_gone(self):
        self.assertIn(
            "backs no promise any more",
            self.after(LEAN, "--= docs/bft.md#keys\n--# A key is for one epoch.\n", ""),
        )

    def test_quotes_of_what_backs_nothing(self):
        for path, old, new, why in [
            (LEAN, "theorem once", "def once", "not right above a theorem"),
            (QUINT, "    once,\n", "    twice,\n", "`safety` does not check `once`"),
            (RUST, "#[test]", "#[inline]", "is no test"),
            (GO, "func TestAKey", "func aKey", "is not right above a test"),
            (RUST, "#[inline]", "#[test]\n    #[ignore]", "is ignored"),
        ]:
            with self.subTest(path, why=why):
                # An update does not put up with it either.
                self.assertIn(why, self.after(path, old, new, update=True))

    def test_a_part_of_a_promise(self):
        self.assertIn("no whole promise", self.after(RUST, "is for one epoch", "is for one"))

    def test_a_promise_that_nothing_backs(self):
        listed = ".duvet/requirements/bft.toml"
        self.assertIn("no `todo` says why", self.after(listed, 'reason = "Not proved."\n', ""))

    def test_a_promise_that_is_backed_after_all(self):
        self.assertIn(
            "take its `todo` out", self.after(RUST, "A key is for one epoch.", "Nobody waits.")
        )

    def test_a_list_that_was_edited(self):
        self.assertIn(
            "is not what the quotes say", self.after("docs/promises.md", "Not proved.", "Proved.")
        )


if __name__ == "__main__":
    unittest.main()
