use super::{Page, Works};

const PAGE: &str = r"# What works

Every example comes after this:

```sql
CREATE TABLE a (b INT);
INSERT INTO a
  VALUES (1);
```

## One

| Feature | Works | Example |
| --- | --- | --- |
| `UNION`, and more | yes | `SELECT 1`<br>`SELECT 2` |
| Bits | no | `SELECT 1 \| 2` |

| Other | Table |
| --- | --- |
| yes | `no` |

## Two

| Feature | Works | Example |
| --- | --- | --- |
| Odd names | yes | `` MATCH (n:`a b`) `` and `c\d` |
| Nothing to show | no | |
";

#[test]
fn a_page_says_what_works() {
    let page = Page::read(PAGE);
    assert_eq!(
        page.before(),
        ["CREATE TABLE a (b INT)", "INSERT INTO a\n  VALUES (1)"]
    );
    let rows = page.rows().iter();
    let rows: Vec<_> = rows
        .map(|row| (row.section(), row.feature(), row.works()))
        .collect();
    assert_eq!(
        rows,
        [
            ("One", "`UNION`, and more", Works::Yes),
            ("One", "Bits", Works::No),
            ("Two", "Odd names", Works::Yes),
            ("Two", "Nothing to show", Works::No),
        ]
    );
    assert_eq!(page.rows()[0].examples(), ["SELECT 1", "SELECT 2"]);
    let yes: Vec<_> = page.examples(Works::Yes).collect();
    assert_eq!(yes, ["SELECT 1", "SELECT 2", "MATCH (n:`a b`)", r"c\d"]);
    assert_eq!(
        page.examples(Works::No).collect::<Vec<_>>(),
        ["SELECT 1 | 2"]
    );
}

#[test]
fn a_page_without_code_or_tables_says_nothing() {
    let page = Page::read("# Title\n\nSome `text`, and a | bar. An open ` tick.\n");
    assert_eq!((page.before(), page.rows()), (&[][..], &[][..]));
    let open = Page::read("| Open | yes | `one` and `two |\n");
    assert_eq!(open.examples(Works::Yes).collect::<Vec<_>>(), ["one"]);
}
