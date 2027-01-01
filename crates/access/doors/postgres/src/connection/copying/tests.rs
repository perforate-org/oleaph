use proptest::collection::vec;
use proptest::option;
use proptest::prelude::*;

use leaph_sql::CopyStatement;

use oleaph_doors::Store;

use super::*;

const NAMES: [&str; 3] = ["a", "b", "c"];

/// More rows than any of these tests writes.
const MOST: usize = 10_000;

/// How the rows of columns called [`NAMES`] are written with `options`, of
/// which one is for those that are sent alone.
fn layout(options: &str) -> Layout {
    let way = if options.contains("FORCE_QUOTE") {
        "TO STDOUT"
    } else {
        "FROM STDIN"
    };
    let copy = CopyStatement::of(&format!("COPY t {way} ({options})"));
    let copy = copy.unwrap().unwrap();
    Layout::of(copy.layout(), &NAMES.map(str::to_owned)).unwrap()
}

/// The rows in `pieces`, which are written with `options`, or why one is
/// none and how many were begun to be read.
fn read(options: &str, pieces: &[&[u8]]) -> Result<Vec<Row>, (String, usize)> {
    let columns = NAMES.map(|name| Column {
        name: name.to_owned(),
        kind: None,
    });
    let mut reader = Reader::new(layout(options));
    let mut rows = Vec::new();
    let more = pieces.iter().map(|piece| (*piece, Stage::More));
    for (piece, stage) in more.chain([(&[][..], Stage::Over)]) {
        reader.push(piece);
        loop {
            match reader.next(stage, &columns) {
                Ok(Some(_)) if rows.len() == MOST => {
                    return Err(("there is no end of rows".to_owned(), MOST));
                }
                Ok(Some(row)) => rows.push(row),
                Ok(None) => break,
                Err(why) => return Err((format!("{why:?}"), reader.count())),
            }
        }
    }
    Ok(rows)
}

/// `rows` as they are written with `options`.
fn write(options: &str, rows: &[Row]) -> Vec<u8> {
    let layout = layout(options);
    let mut out = Vec::new();
    if matches!(layout, Layout::Binary) {
        binary::begin(&mut out);
    }
    for row in rows {
        let values = row.iter().map(Option::as_deref);
        layout.write(values, row.len(), &mut out);
    }
    if matches!(layout, Layout::Binary) {
        binary::end(&mut out);
    }
    out
}

/// A row of these values, `-` being NULL.
fn row(values: &[&str]) -> Row {
    let values = values.iter();
    let value = |value: &&str| (*value != "-").then(|| value.as_bytes().to_vec());
    values.map(value).collect()
}

/// The rows of `written` in one piece, which there is nothing wrong with.
fn good(options: &str, written: &str) -> Vec<Row> {
    read(options, &[written.as_bytes()]).unwrap()
}

/// Has `written` fail because of `why` in the line `at`.
fn bad(options: &str, written: impl AsRef<[u8]>, (why, at): (&str, usize)) {
    let (said, count) = read(options, &[written.as_ref()]).unwrap_err();
    assert!(said.contains(why), "{said}");
    assert_eq!(count, at, "{said}");
}

#[test]
fn a_line_is_a_row_of_values() {
    let written = "a\tb\\tc\n\\N\t\\\\N\n\n\\x41\\x4g\t\\1012\\0x\\q\t\\xg";
    let meant = [
        row(&["a", "b\tc"]),
        row(&["-", "\\N"]),
        row(&[""]),
        row(&["A\u{4}g", "A2\0xq", "xg"]),
    ];
    assert_eq!(good("FORMAT text", written), meant);
    // Each byte with a letter of its own, and one that has none.
    let letters = "\\b\\f\\n\\r\\t\\v\\||no|\\no|x\\\n";
    assert_eq!(
        good("DELIMITER '|', NULL 'no'", letters),
        [row(&["\u{8}\u{c}\n\r\t\u{b}|", "-", "\no", "x\n"])]
    );
    // What comes after the end of all is no row.
    assert_eq!(good("FORMAT text", "a\r\n\\.\r\nb\r\nc"), [row(&["a"])]);
    for (broken, why, at) in [
        ("a\nb\\.\n", "end-of-copy marker", 2),
        ("a\nb\r\n", "literal carriage return", 2),
        ("a\r\nb\n", "literal newline", 2),
        ("a\rb\n", "literal carriage return", 1),
        ("a\n\nb\r", "literal carriage return", 3),
    ] {
        bad("FORMAT text", broken, (why, at));
    }
}

#[test]
fn a_line_has_values_in_quotes() {
    let said = "FORMAT csv, QUOTE '''', ESCAPE '\\', NULL 'no', DELIMITER ';'";
    // Columns that say which of their values are NULL.
    let forced = "FORMAT csv, FORCE_NOT_NULL (a), FORCE_NULL (b)";
    for (options, written, meant) in [
        ("FORMAT csv", "a,\"b,\"\"\n\",\n", ["a", "b,\"\n", "-"]),
        ("FORMAT csv", "\"\",x\"y,z\"w,\n", ["", "xy,zw", "-"]),
        (said, "'a\\'\\\\\\b';no;'no'\n", ["a'\\\\b", "-", "no"]),
        (forced, ",\"\",\"\"\n", ["", "-", ""]),
    ] {
        assert_eq!(good(options, written), [row(&meant)], "{written}");
    }
    for (written, why, at) in [
        ("a\n\"b\n\n", "unterminated", 2),
        ("\"a\n\n\"\nb\rc", "unquoted carriage return", 4),
        ("a\r\nb\n", "unquoted newline", 2),
    ] {
        bad("FORMAT csv", written, (why, at));
    }
}

#[test]
fn the_end_of_all_is_a_value_in_quotes_unless_it_comes_last() {
    let rows = good("FORMAT csv", "a\n\\.\n\\.\nb\n\\.\n");
    let end = row(&["\\."]);
    assert_eq!(rows, [row(&["a"]), end.clone(), end.clone(), row(&["b"])]);
    let written = write("FORMAT csv", &[end.clone(), row(&["\\.", "x"])]);
    assert_eq!(written, b"\"\\.\"\n\\.,x\n");
    assert_eq!(read("FORMAT csv", &[&*written]).unwrap()[0], end);
}

#[test]
fn a_header_is_passed_over_or_has_to_be_right() {
    for options in ["HEADER, FORMAT text", "HEADER, FORMAT csv"] {
        assert!(good(options, "x\n\\.\n").is_empty());
        assert_eq!(good(options, "x\ny\n"), [row(&["y"])]);
    }
    assert_eq!(
        good("HEADER match, FORMAT csv", "a,b,c\n1,2,3"),
        [row(&["1", "2", "3"])]
    );
    let why = ("got \\\"B\\\", expected \\\"b\\\"", 1);
    bad("HEADER match, FORMAT csv", "a,B,c\n", why);
}

#[test]
fn rows_in_binary_say_how_long_they_are() {
    let rows = [row(&["a", "-", ""]), row(&[])];
    let written = write("FORMAT binary", &rows);
    let head = b"PGCOPY\n\xFF\r\n\0\0\0\0\0\0\0\0\0";
    let body = b"\0\x03\0\0\0\x01a\xFF\xFF\xFF\xFF\0\0\0\0\0\0\xFF\xFF";
    assert_eq!(written, [&head[..], body].concat());
    // The header may say more, which is passed over, and the end nothing.
    let more = [&head[..15], b"\0\0\0\x02xx", &body[..15]].concat();
    assert_eq!(read("FORMAT binary", &[&more]).unwrap(), rows[..1]);

    let after = |bytes: &[u8]| [&head[..], bytes].concat();
    bad("FORMAT binary", "PGCOPY\n\0\r\n\0", ("signature", 1));
    bad("FORMAT binary", "PGCOPY", ("unexpected EOF", 1));
    bad(
        "FORMAT binary",
        [&head[..11], &[0, 1, 0, 0]].concat(),
        ("unexpected EOF", 1),
    );
    bad(
        "FORMAT binary",
        [&head[..11], &[0, 1, 0, 0, 0, 0, 0, 0]].concat(),
        ("critical", 1),
    );
    bad(
        "FORMAT binary",
        [&head[..15], &[0xFF; 4]].concat(),
        ("wrong length", 1),
    );
    bad(
        "FORMAT binary",
        after(&[0, 1, 0xFF, 0xFF, 0xFF, 0xFE]),
        ("invalid field size", 1),
    );
    bad("FORMAT binary", after(&body[..13]), ("unexpected EOF", 1));
    bad("FORMAT binary", after(&[0]), ("unexpected EOF", 1));
    bad(
        "FORMAT binary",
        [&written[..], &[0]].concat(),
        ("after EOF marker", 3),
    );
}

/// Bytes that mean something in lines, and some that do not.
fn value() -> impl Strategy<Value = Option<Vec<u8>>> {
    let byte = prop::sample::select(b"\\N.,|\"'\t\n\r\x0b0x8a\xFF".to_vec());
    option::of(vec(byte, 0..6))
}

proptest! {
    #[test]
    fn what_was_written_is_read_whatever_pieces_it_comes_in(
        rows in vec([value(), value()].prop_map(Vec::from), 0..5),
        cuts in vec(1_usize..9, 1..6),
    ) {
        for options in [
            "FORMAT text",
            "FORMAT text, DELIMITER '|', NULL ''",
            "FORMAT csv",
            "FORMAT csv, FORCE_QUOTE *, ESCAPE '\\', NULL '\\N'",
            "FORMAT binary",
        ] {
            // What reads them has nothing to say of what is quoted.
            let reads = options.replace("FORCE_QUOTE *, ", "");
            // Without a mark of its own, a text that is empty is as NULL.
            let is_kept = !options.contains("''");
            let kept = |value: &Option<Vec<u8>>| {
                value.clone().filter(|value| is_kept || !value.is_empty())
            };
            let meant: Vec<Row> = rows.iter().map(|row| row.iter().map(kept).collect()).collect();
            let out = write(options, &rows);
            let mut pieces = Vec::new();
            let mut rest = &*out;
            for cut in cuts.iter().cycle() {
                let (piece, more) = rest.split_at(rest.len().min(*cut));
                pieces.push(piece);
                rest = more;
                if rest.is_empty() {
                    break;
                }
            }
            prop_assert_eq!(read(&reads, &pieces), Ok(meant), "{}", options);
        }
    }

    #[test]
    fn whatever_comes_is_rows_or_told_why_not(bytes in vec(any::<u8>(), 0..64)) {
        let binary = [b"PGCOPY\n\xFF\r\n\0\0\0\0\0\0\0\0\0", &*bytes].concat();
        for options in ["FORMAT text", "FORMAT csv"] {
            let _rows = read(options, &[&bytes]);
        }
        let _rows = read("FORMAT binary", &[&binary]);
    }
}

/// Rows of one column `a` that are arriving, none so far, counted by `load`.
fn arriving(load: Load) -> Arriving {
    let copy = CopyStatement::of("COPY t FROM STDIN").unwrap().unwrap();
    let columns = vec![Column {
        name: "a".to_owned(),
        kind: None,
    }];
    let layout = Layout::of(copy.layout(), &["a".to_owned()]).unwrap();
    Arriving {
        table: "t".to_owned(),
        reader: Reader::new(layout),
        waiting: vec![Vec::new()],
        columns,
        insert: Text::sql("INSERT INTO t VALUES ($1)".to_owned()),
        format: Format::Text,
        rows: 0,
        bytes: 0,
        load,
        added: Added::No,
        company: Company::Alone,
        then: Then::Heed,
        since: Duration::ZERO,
    }
}

#[test]
fn as_many_rows_are_added_at_once_as_one_statement_takes() {
    let loads = |lengths: &[usize]| {
        let mut arriving = arriving(Load::from(None));
        for length in lengths {
            let line = format!("{}\n", "x".repeat(*length));
            arriving.push(line.as_bytes()).unwrap();
        }
        // One after the other, up to where there are no more to be read.
        let mut loads = Vec::new();
        for _ in 0..=lengths.len() {
            let batch = arriving.read(Stage::Over, None).unwrap();
            loads.push(arriving.rows);
            let _asked = arriving.add(batch);
            if batch == Batch::Part {
                break;
            }
        }
        loads
    };
    assert_eq!(loads(&[]), [0]);
    assert_eq!(loads(&[1; MOST_ROWS - 1]), [MOST_ROWS - 1]);
    assert_eq!(loads(&[1; MOST_ROWS]), [MOST_ROWS, 0]);
    assert_eq!(loads(&[1; MOST_ROWS + 1]), [MOST_ROWS, 1]);
    // Rows that are long are fewer.
    assert_eq!(loads(&[MOST_BYTES - 1, 1, 1]), [2, 1]);
    assert_eq!(loads(&[MOST_BYTES - 2, 1, 1]), [3, 0]);
    assert_eq!(loads(&[MOST_BYTES, MOST_BYTES + 1, 1]), [1, 1, 1]);
}

#[test]
fn rows_that_are_arriving_are_counted() {
    let load = Load::within(&Store::of(2000), None);
    let mut arriving = arriving(load);
    arriving.push(&[b'x'; 400]).unwrap();
    assert_eq!(arriving.read(Stage::More, None), Ok(Batch::Part));
    assert_eq!(arriving.load.held(), 400, "of a line that did not end yet");
    arriving.push(b"\n").unwrap();
    assert_eq!(arriving.read(Stage::More, None), Ok(Batch::Part));
    arriving.push(b"").unwrap();
    let row = 400 + size_of::<Value>();
    assert_eq!(arriving.load.held(), row, "of a row that waits");
    let _asked = arriving.add(Batch::Part);
    assert_eq!(arriving.read(Stage::More, None), Ok(Batch::Part));
    assert_eq!(arriving.load.held(), 0);

    let crowded = arriving.push(&[b'x'; 1001]).unwrap_err();
    assert_eq!(crowded.code(), "53200");
}

#[test]
fn rows_of_many_short_values_are_fewer_at_once() {
    let mut arriving = arriving(Load::from(None));
    let wide = MOST_HELD.div_ceil(size_of::<Value>());
    arriving.columns = vec![arriving.columns[0].clone(); wide];
    arriving.waiting = vec![Vec::new(); wide];
    let row = format!("{}\n", vec![r"\N"; wide].join("\t"));
    arriving.push(row.repeat(2).as_bytes()).unwrap();
    assert_eq!(arriving.read(Stage::More, None), Ok(Batch::Full));
    assert_eq!(arriving.rows, 1);
}

#[test]
fn a_value_that_is_told_of_fits_a_line() {
    for of in ["a", "é"] {
        for all in ["", of, &of.repeat(100)] {
            assert_eq!(shortened(all.as_bytes()), all);
        }
        let short = format!("{}...", of.repeat(100));
        assert_eq!(shortened(of.repeat(101).as_bytes()), short);
    }
}
