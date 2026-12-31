//! What a call logged, as records.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::io::{self, Write as _};
use std::iter;

use flate2::Compression;
use flate2::write::GzEncoder;
use oleaph_logs::{Entry, Fact, Level, Moment, Record as Told};
use serde::Serialize;

/// Where something was logged.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Origin {
    space: String,
    source: String,
    node: String,
}

impl Origin {
    /// By `source`, an app of `space` or its database, on `node`.
    #[must_use]
    pub fn new((space, source): (String, String), node: String) -> Self {
        Self {
            space,
            source,
            node,
        }
    }
}

/// What a call logged, or a statement, as it is to be sent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Call {
    origin: Origin,
    /// The same whenever, and from whichever node, it is sent.
    uid: String,
    entry: Entry,
}

impl Call {
    /// The `entry` of `origin`, which `uid` tells from all others.
    #[must_use]
    pub const fn new(origin: Origin, uid: String, entry: Entry) -> Self {
        Self { origin, uid, entry }
    }

    /// About how many bytes it takes.
    #[must_use]
    pub fn size(&self) -> u64 {
        self.entry.size()
    }

    /// When it began.
    #[must_use]
    pub const fn at(&self) -> Moment {
        self.entry.at()
    }

    /// What `record`, one of its own, is in the words of the protocol.
    fn record<'a>(&'a self, record: Told<'a>) -> Record<'a> {
        let entry = &self.entry;
        let nanos = u128::from(entry.at().millis()).saturating_mul(1_000_000);
        let uid = format!("{}-{}", self.uid, record.name);
        let uid = ("log.record.uid", Value::text(uid));
        let facts = record.facts.into_iter();
        let facts = facts.filter_map(|(key, fact)| Some((key, Value::of(fact)?)));
        let (severity_number, severity_text) = severity(record.level);
        Record {
            time_unix_nano: nanos.to_string(),
            observed_time_unix_nano: nanos.to_string(),
            severity_number,
            severity_text,
            event_name: record.event,
            body: Value::text(record.text),
            attributes: iter::once(uid).chain(facts).collect(),
            trace_id: hex(&entry.request().bytes()),
        }
    }
}

/// What a collector is asked to take in, or a line of a file for it.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Export<'a> {
    resource_logs: Vec<OfOne<'a>>,
}

/// What one version of an app logged on one node.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct OfOne<'a> {
    resource: Resource<'a>,
    scope_logs: [Scoped<'a>; 1],
}

#[derive(Serialize)]
struct Resource<'a> {
    attributes: Attributes<'a>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Scoped<'a> {
    scope: Scope,
    log_records: Vec<Record<'a>>,
}

#[derive(Serialize)]
struct Scope {
    name: &'static str,
}

/// Moments, and ids of more than 53 bits, are texts, as the protocol wants.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Record<'a> {
    time_unix_nano: String,
    observed_time_unix_nano: String,
    severity_number: u8,
    severity_text: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    event_name: Option<&'static str>,
    body: Value<'a>,
    attributes: Attributes<'a>,
    trace_id: String,
}

#[derive(Serialize)]
#[serde(transparent)]
struct Attributes<'a>(Vec<Attribute<'a>>);

#[derive(Serialize)]
struct Attribute<'a> {
    key: &'static str,
    value: Value<'a>,
}

impl<'a> FromIterator<(&'static str, Value<'a>)> for Attributes<'a> {
    fn from_iter<I: IntoIterator<Item = (&'static str, Value<'a>)>>(iter: I) -> Self {
        let all = iter.into_iter();
        Self(all.map(|(key, value)| Attribute { key, value }).collect())
    }
}

/// A value, under the name of its type.
#[derive(Serialize)]
#[serde(untagged, rename_all_fields = "camelCase")]
enum Value<'a> {
    Text {
        string_value: Cow<'a, str>,
    },
    /// A number of 64 bits, as a text.
    Int {
        int_value: String,
    },
    Double {
        double_value: f64,
    },
    Array {
        array_value: Values<'a>,
    },
}

#[derive(Serialize)]
struct Values<'a> {
    values: Vec<Value<'a>>,
}

impl<'a> Value<'a> {
    fn text(text: impl Into<Cow<'a, str>>) -> Self {
        Self::Text {
            string_value: text.into(),
        }
    }

    /// The value of `fact`, unless it is of a kind that is not known here.
    fn of(fact: Fact<'a>) -> Option<Self> {
        Some(match fact {
            Fact::Text(text) => Self::text(text),
            Fact::Count(count) => Self::Int {
                // The protocol knows signed ones only.
                int_value: i64::try_from(count).unwrap_or(i64::MAX).to_string(),
            },
            Fact::Seconds(double_value) => Self::Double { double_value },
            Fact::Names(names) => Self::Array {
                array_value: Values {
                    values: names.into_iter().map(Self::text).collect(),
                },
            },
            _ => return None,
        })
    }
}

/// The number and the name that OpenTelemetry has for `level`.
const fn severity(level: Level) -> (u8, &'static str) {
    match level {
        Level::Debug => (5, "DEBUG"),
        Level::Warn => (13, "WARN"),
        Level::Error => (17, "ERROR"),
        Level::Info | _ => (9, "INFO"),
    }
}

fn hex(bytes: &[u8]) -> String {
    let digits = bytes.iter().map(|byte| format!("{byte:02x}"));
    digits.collect()
}

/// The JSON of what `calls` logged, an `ExportLogsServiceRequest`.
///
/// # Errors
///
/// None that is known of: whatever a call logged can be written.
pub fn request<'a>(calls: impl IntoIterator<Item = &'a Call>) -> io::Result<Vec<u8>> {
    let mut of: BTreeMap<_, Vec<Record<'_>>> = BTreeMap::new();
    for call in calls {
        let told = call.entry.records();
        let records = of.entry((&call.origin, told.version)).or_default();
        records.extend(told.all.into_iter().map(|record| call.record(record)));
    }
    let resource_logs = of.into_iter().map(|((origin, version), log_records)| {
        let named = [
            ("service.name", &origin.source),
            ("service.namespace", &origin.space),
            ("service.instance.id", &origin.node),
        ];
        let named = named.map(|(key, text)| (key, Value::text(text)));
        let version = version.map(|version| ("service.version", Value::text(version)));
        let attributes = named.into_iter().chain(version).collect();
        let scope = Scope { name: "oleaph" };
        OfOne {
            resource: Resource { attributes },
            scope_logs: [Scoped { scope, log_records }],
        }
    });
    let export = Export {
        resource_logs: resource_logs.collect(),
    };
    serde_json::to_vec(&export).map_err(io::Error::other)
}

/// `bytes`, compressed with gzip.
///
/// # Errors
///
/// When there is no memory for it.
pub fn zipped(bytes: &[u8]) -> io::Result<Vec<u8>> {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(bytes)?;
    encoder.finish()
}

#[cfg(test)]
pub(crate) mod tests {
    use std::io::Read as _;
    use std::time::Duration;

    use flate2::read::GzDecoder;
    use oleaph_logs::{Effort, Entry, Level, Lines, Moment, Outcome, RequestId, Trigger, Work};
    use serde_json::{Value, json};

    use super::{Call, Origin, request, zipped};

    /// The call of an app on `node`, which printed `texts`.
    pub(crate) fn call(node: &str, texts: &[&str]) -> Call {
        let mut lines = Lines::NONE;
        for text in texts {
            lines.push(Level::Warn, text);
        }
        let work = Work::new([0xAB; 32], Trigger::Http, "/pay");
        let entry = Entry::new(Moment::from_millis(5), work, Outcome::Answered(500), lines)
            .of(RequestId::from_bytes([1; 16]))
            .on(u64::MAX)
            .costing(Duration::from_millis(1500), 7);
        let origin = Origin::new(("games".to_owned(), "shop".to_owned()), node.to_owned());
        Call::new(origin, "u".to_owned(), entry)
    }

    fn told(calls: &[Call]) -> Value {
        serde_json::from_slice(&request(calls).unwrap()).unwrap()
    }

    /// The value of the attribute `key` in `of`.
    fn attribute<'a>(of: &'a Value, key: &str) -> &'a Value {
        let mut all = of["attributes"].as_array().unwrap().iter();
        let found = all.find(|attribute| attribute["key"] == key);
        found.map_or(&Value::Null, |attribute| &attribute["value"])
    }

    #[test]
    fn a_call_is_as_large_as_what_it_printed() {
        let [short, long] = ["a", "abc"].map(|text| call("n1", &[text]).size());
        assert_eq!(long, short + 2);
    }

    //= docs/apps.md#send-the-logs-elsewhere
    //# The number of the request is the id of the trace, `service.name` is the app and
    //# `service.namespace` the space.
    #[test]
    fn a_line_and_what_its_call_came_to_are_records_of_the_app() {
        let told = told(&[call("n1", &["low"])]);
        let of = &told["resourceLogs"][0];
        let resource = &of["resource"];
        for (key, value) in [
            ("service.name", "shop"),
            ("service.namespace", "games"),
            ("service.instance.id", "n1"),
            ("service.version", &"ab".repeat(32)),
        ] {
            assert_eq!(*attribute(resource, key), json!({ "stringValue": value }));
        }
        assert_eq!(of["scopeLogs"][0]["scope"]["name"], "oleaph");
        let records = of["scopeLogs"][0]["logRecords"].as_array().unwrap();
        let [line, came] = records.as_slice() else {
            panic!("{records:?}");
        };
        assert_eq!(line["body"], json!({ "stringValue": "low" }));
        assert_eq!(line["severityNumber"], 13);
        assert_eq!(line["severityText"], "WARN");
        assert_eq!(line["timeUnixNano"], "5000000");
        assert_eq!(line["observedTimeUnixNano"], "5000000");
        assert_eq!(line["traceId"], "01".repeat(16));
        assert_eq!(line.get("eventName"), None);
        assert_eq!(*attribute(line, "oleaph.line"), json!({ "intValue": "0" }));
        let uid = |record| attribute(record, "log.record.uid")["stringValue"].clone();
        assert_eq!((uid(line), uid(came)), (json!("u-0"), json!("u-call")));
        assert_eq!(came["severityNumber"], 17);
        assert_eq!(came["eventName"], "oleaph.call");
        let heading = came["body"]["stringValue"].as_str().unwrap();
        assert!(heading.starts_with("http /pay 500 request "), "{heading}");
        for (key, value) in [
            ("url.path", json!({ "stringValue": "/pay" })),
            ("http.response.status_code", json!({ "intValue": "500" })),
            ("oleaph.duration", json!({ "doubleValue": 1.5 })),
            (
                "oleaph.shard",
                json!({ "stringValue": u64::MAX.to_string() }),
            ),
            ("oleaph.fuel", json!({ "intValue": "7" })),
            ("oleaph.lines", json!({ "intValue": "1" })),
            ("oleaph.trigger", json!({ "stringValue": "http" })),
        ] {
            assert_eq!(*attribute(came, key), value, "{key}");
        }
    }

    #[test]
    fn what_ran_on_a_node_is_told_together() {
        let told = told(&[call("n1", &[]), call("n2", &[]), call("n1", &["a", "b"])]);
        let resources = told["resourceLogs"].as_array().unwrap();
        let counts: Vec<usize> = resources
            .iter()
            .map(|of| of["scopeLogs"][0]["logRecords"].as_array().unwrap().len())
            .collect();
        assert_eq!(counts, [4, 1]);
    }

    #[test]
    fn a_statement_says_what_it_did() {
        let said = |outcome| {
            let work = Work::statement(Trigger::Sql, "SELECT ?");
            let entry = Entry::new(Moment::from_millis(1), work, outcome, Lines::NONE);
            let effort = Effort::reading(9).by(["title"]);
            let entry = entry
                .times(3)
                .after(effort.waiting(Duration::from_millis(500)));
            let named = ("games".to_owned(), "@database".to_owned());
            let origin = Origin::new(named, "n1".to_owned());
            let told = told(&[Call::new(origin, "u".to_owned(), entry)]);
            let of = &told["resourceLogs"][0];
            assert_eq!(*attribute(&of["resource"], "service.version"), Value::Null);
            of["scopeLogs"][0]["logRecords"][0].clone()
        };
        let read = said(Outcome::Rows(2));
        assert_eq!(read["eventName"], "oleaph.statement");
        for (key, value) in [
            ("db.query.text", json!({ "stringValue": "SELECT ?" })),
            ("db.response.returned_rows", json!({ "intValue": "2" })),
            ("oleaph.rows_read", json!({ "intValue": "9" })),
            ("oleaph.waited", json!({ "doubleValue": 0.5 })),
            ("oleaph.times", json!({ "intValue": "3" })),
            (
                "oleaph.indexes",
                json!({ "arrayValue": { "values": [{ "stringValue": "title" }] } }),
            ),
            ("oleaph.shard", Value::Null),
        ] {
            assert_eq!(*attribute(&read, key), value, "{key}");
        }
        let failed = said(Outcome::Failed("23505".to_owned()));
        let why = attribute(&failed, "exception.message");
        assert_eq!(*why, json!({ "stringValue": "23505" }));
    }

    #[test]
    fn what_is_zipped_is_what_it_was() {
        let mut read = Vec::new();
        let zipped = zipped(b"hello").unwrap();
        let _count = GzDecoder::new(&*zipped).read_to_end(&mut read).unwrap();
        assert_eq!(read, b"hello");
    }
}
