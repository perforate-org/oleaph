//! What a call says through the crate `tracing`, handed to the node that runs
//! it, with the values of the spans that it is in.

use std::collections::BTreeMap;
use std::collections::btree_map::Entry;
use std::fmt::Debug;
use std::sync::{Mutex, MutexGuard, PoisonError};

use tracing_core::field::{Field, Visit};
use tracing_core::span::{Attributes, Current, Id, Record};
use tracing_core::{Dispatch, Event, Level, Metadata, Subscriber, dispatcher};

use super::{Written, node, quoted};

/// The field that holds the words of an event.
const MESSAGE: &str = "message";
/// The field that names the spans that an event is in.
const SPAN: &str = "span";

/// Has the call's events logged by the node from now on, unless the app set a
/// subscriber of its own.
pub(super) fn install() {
    if !dispatcher::has_been_set() {
        let spans = Dispatch::new(Spans::said_by(node::print));
        let _raced = dispatcher::set_global_default(spans);
    }
}

/// The spans of a call, whose events go to the node.
#[derive(Debug)]
struct Spans {
    say: fn(node::Level, &str),
    open: Mutex<Open>,
}

/// The spans that something still holds.
#[derive(Debug, Default)]
struct Open {
    spans: BTreeMap<u64, Span>,
    /// How many there were.
    count: u64,
    /// Those that were entered and not left, the innermost last.
    entered: Vec<u64>,
}

#[derive(Debug)]
struct Span {
    metadata: &'static Metadata<'static>,
    parent: Option<u64>,
    values: Values,
    /// How many hold it, the spans within it among them.
    holders: usize,
}

/// Values by their names, each as JSON, in the order they were told in.
#[derive(Debug, Default)]
struct Values(Vec<(&'static str, String)>);

impl Spans {
    fn said_by(say: fn(node::Level, &str)) -> Self {
        Self {
            say,
            open: Mutex::default(),
        }
    }

    /// The spans. Nothing of the app runs while they are held: what writes one
    /// of its values may say something itself.
    fn open(&self) -> MutexGuard<'_, Open> {
        self.open.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Open {
    /// The span that the call is in.
    fn here(&self) -> Option<u64> {
        self.entered.last().copied()
    }

    /// The span `id` and those around it, the innermost first: no more than
    /// there are.
    fn from(&self, id: Option<u64>) -> impl Iterator<Item = &Span> {
        let first = id.and_then(|id| self.spans.get(&id));
        let around = std::iter::successors(first, |span| self.spans.get(&span.parent?));
        around.take(self.spans.len())
    }

    fn hold(&mut self, id: u64) {
        if let Some(span) = self.spans.get_mut(&id) {
            span.holders = span.holders.saturating_add(1);
        }
    }

    /// Lets go of the span `id`, and with the last to hold it, it of the one
    /// around it. Says whether that was the last.
    fn release(&mut self, id: u64) -> bool {
        let mut next = Some(id);
        while let Some(released) = next {
            let Entry::Occupied(mut held) = self.spans.entry(released) else {
                break;
            };
            let span = held.get_mut();
            span.holders = span.holders.saturating_sub(1);
            if span.holders > 0 {
                break;
            }
            next = held.remove().parent;
        }
        !self.spans.contains_key(&id)
    }
}

impl Subscriber for Spans {
    fn enabled(&self, metadata: &Metadata<'_>) -> bool {
        *metadata.level() <= Level::DEBUG
    }

    fn new_span(&self, span: &Attributes<'_>) -> Id {
        let mut values = Values::default();
        span.record(&mut values);
        let mut open = self.open();
        let parent = if span.is_contextual() {
            open.here()
        } else {
            span.parent().map(Id::into_u64)
        };
        if let Some(parent) = parent {
            open.hold(parent);
        }
        open.count = open.count.saturating_add(1);
        let id = open.count;
        let new = Span {
            metadata: span.metadata(),
            parent,
            values,
            holders: 1,
        };
        let _new = open.spans.insert(id, new);
        drop(open);
        Id::from_u64(id)
    }

    fn record(&self, span: &Id, values: &Record<'_>) {
        let mut told = Values::default();
        values.record(&mut told);
        if let Some(held) = self.open().spans.get_mut(&span.into_u64()) {
            for (name, value) in told.0 {
                held.values.set(name, value);
            }
        }
    }

    fn record_follows_from(&self, _span: &Id, _follows: &Id) {}

    fn event(&self, event: &Event<'_>) {
        let mut said = Said::default();
        event.record(&mut said);
        let open = self.open();
        let around = if event.is_contextual() {
            open.here()
        } else {
            event.parent().map(Id::into_u64)
        };
        let line = said.within(open.from(around));
        drop(open);
        (self.say)(level(*event.metadata().level()), &line);
    }

    fn enter(&self, span: &Id) {
        self.open().entered.push(span.into_u64());
    }

    fn exit(&self, span: &Id) {
        let mut open = self.open();
        let left = open.entered.iter().rposition(|id| *id == span.into_u64());
        if let Some(left) = left {
            let _left = open.entered.remove(left);
        }
    }

    fn clone_span(&self, id: &Id) -> Id {
        self.open().hold(id.into_u64());
        id.clone()
    }

    fn try_close(&self, id: Id) -> bool {
        self.open().release(id.into_u64())
    }

    fn current_span(&self) -> Current {
        let open = self.open();
        let Some(id) = open.entered.last() else {
            return Current::none();
        };
        open.spans.get(id).map_or_else(Current::none, |span| {
            Current::new(Id::from_u64(*id), span.metadata)
        })
    }
}

/// What the node calls `level`; it is asked for none below debug.
const fn level(level: Level) -> node::Level {
    match level {
        Level::ERROR => node::Level::Error,
        Level::WARN => node::Level::Warn,
        Level::INFO => node::Level::Info,
        _ => node::Level::Debug,
    }
}

/// What an event says.
#[derive(Debug, Default)]
struct Said {
    message: Option<String>,
    values: Values,
}

impl Said {
    /// The line that tells it within `spans`, the innermost first: its message
    /// as it is, or JSON when there is more. Of values of one name the innermost
    /// is told.
    fn within<'a>(self, spans: impl Iterator<Item = &'a Span>) -> String {
        let Self { message, values } = self;
        let mut names = Vec::new();
        let mut all = Values::default();
        if let Some(message) = &message {
            all.put(MESSAGE, || quoted(message));
        }
        for (name, value) in values.0 {
            all.put(name, || value);
        }
        for span in spans {
            names.push(span.metadata.name());
            for (name, value) in &span.values.0 {
                all.put(name, || value.clone());
            }
        }
        if !names.is_empty() {
            names.reverse();
            all.put(SPAN, || quoted(&names.join(":")));
        }
        match (message, all.0.as_slice()) {
            (Some(message), [_]) => message,
            _ => all.json(),
        }
    }
}

impl Values {
    /// Has `name` stand for `value`, whatever it was.
    fn set(&mut self, name: &'static str, value: String) {
        if let Some((_, held)) = self.0.iter_mut().find(|(known, _)| *known == name) {
            *held = value;
        } else {
            self.0.push((name, value));
        }
    }

    /// Adds `value` as `name`, unless there is one of the name.
    fn put(&mut self, name: &'static str, value: impl FnOnce() -> String) {
        if self.0.iter().all(|(known, _)| *known != name) {
            self.0.push((name, value()));
        }
    }

    fn json(&self) -> String {
        let pairs = self.0.iter();
        let pairs = pairs.map(|(name, value)| format!("{}:{value}", quoted(name)));
        format!("{{{}}}", pairs.collect::<Vec<_>>().join(","))
    }

    /// Has the field `of` stand for what `write` writes.
    fn write(&mut self, of: &Field, write: impl FnOnce(&mut Written<'_>)) {
        let mut value = String::new();
        write(&mut Written(&mut value));
        self.set(of.name(), value);
    }
}

impl Visit for Values {
    fn record_f64(&mut self, field: &Field, value: f64) {
        self.write(field, |written| written.float(value));
    }

    fn record_i64(&mut self, field: &Field, value: i64) {
        self.write(field, |written| written.bare(value));
    }

    fn record_u64(&mut self, field: &Field, value: u64) {
        self.write(field, |written| written.bare(value));
    }

    fn record_bool(&mut self, field: &Field, value: bool) {
        self.write(field, |written| written.bare(value));
    }

    fn record_str(&mut self, field: &Field, value: &str) {
        self.write(field, |written| written.text(value));
    }

    fn record_debug(&mut self, field: &Field, value: &dyn Debug) {
        self.write(field, |written| written.text(format_args!("{value:?}")));
    }
}

impl Visit for Said {
    fn record_f64(&mut self, field: &Field, value: f64) {
        self.values.record_f64(field, value);
    }

    fn record_i64(&mut self, field: &Field, value: i64) {
        self.values.record_i64(field, value);
    }

    fn record_u64(&mut self, field: &Field, value: u64) {
        self.values.record_u64(field, value);
    }

    fn record_bool(&mut self, field: &Field, value: bool) {
        self.values.record_bool(field, value);
    }

    fn record_str(&mut self, field: &Field, value: &str) {
        if field.name() == MESSAGE {
            self.message = Some(value.to_owned());
        } else {
            self.values.record_str(field, value);
        }
    }

    fn record_debug(&mut self, field: &Field, value: &dyn Debug) {
        if field.name() == MESSAGE {
            self.message = Some(format!("{value:?}"));
        } else {
            self.values.record_debug(field, value);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use tracing::{
        Dispatch, Span, debug, dispatcher, error, field, info, info_span, subscriber, trace, warn,
    };

    use super::{Spans, node};

    thread_local! {
        static SAID: RefCell<Vec<(String, String)>> = const { RefCell::new(Vec::new()) };
    }

    fn say(level: node::Level, line: &str) {
        let line = (format!("{level:?}"), line.to_owned());
        SAID.with_borrow_mut(|said| said.push(line));
    }

    /// What `run` says, line by line.
    fn said(run: impl FnOnce()) -> Vec<String> {
        subscriber::with_default(Spans::said_by(say), run);
        let said = SAID.take().into_iter();
        said.map(|(_, line)| line).collect()
    }

    #[test]
    fn an_event_has_its_level_and_a_message_alone_stands_as_it_is() {
        subscriber::with_default(Spans::said_by(say), || {
            trace!("not kept");
            debug!("a");
            info!("b {}", 1);
            warn!("c \"d\"");
            error!("e");
        });
        let told = [
            ("Level::Debug", "a"),
            ("Level::Info", "b 1"),
            ("Level::Warn", "c \"d\""),
            ("Level::Error", "e"),
        ];
        let told = told.map(|(level, line)| (level.to_owned(), line.to_owned()));
        assert_eq!(SAID.take(), told);
    }

    #[test]
    fn values_beside_it_make_it_json() {
        let lines = said(|| {
            warn!(user = 5_u64, left = -1_i64, share = 0.5, paid = false, na = "a\n", at = ?Some(1), rate = f64::NAN, "sold out");
            info!(user = 5);
            info!(message = "said", by = %"ann");
        });
        let told = [
            concat!(
                r#"{"message":"sold out","user":5,"left":-1,"share":0.5,"paid":false,"#,
                r#""na":"a\n","at":"Some(1)","rate":"NaN"}"#,
            ),
            r#"{"user":5}"#,
            r#"{"message":"said","by":"ann"}"#,
        ];
        assert_eq!(lines, told);
    }

    #[test]
    fn an_event_tells_the_values_of_the_spans_that_it_is_in() {
        let lines = said(|| {
            let buy = info_span!("buy", user = 5_u64, order = 1, paid = field::Empty);
            let within = buy.enter();
            info!("a");
            info_span!("pay", order = 71).in_scope(|| {
                info!(left = 0, "b");
                info!(order = 72, "c");
                info!(parent: None, "d");
                info!(parent: &buy, "e");
            });
            let _span = Span::current().record("paid", true).record("order", 2);
            info!("f");
            drop(within);
            info!("g");
        });
        let told = [
            r#"{"message":"a","user":5,"order":1,"span":"buy"}"#,
            r#"{"message":"b","left":0,"order":71,"user":5,"span":"buy:pay"}"#,
            r#"{"message":"c","order":72,"user":5,"span":"buy:pay"}"#,
            "d",
            r#"{"message":"e","user":5,"order":1,"span":"buy"}"#,
            r#"{"message":"f","user":5,"order":2,"paid":true,"span":"buy"}"#,
            "g",
        ];
        assert_eq!(lines, told);
    }

    #[test]
    fn a_span_is_kept_as_long_as_something_is_in_it() {
        let lines = said(|| {
            let outer = info_span!("outer", a = 1);
            let inner = info_span!(parent: &outer, "inner");
            let same = inner.clone();
            drop(outer);
            drop(inner);
            same.in_scope(|| info!("a"));
        });
        assert_eq!(lines, [r#"{"message":"a","a":1,"span":"outer:inner"}"#]);
    }

    #[test]
    fn nothing_is_kept_of_spans_that_are_over() {
        let spans = Dispatch::new(Spans::said_by(say));
        dispatcher::with_default(&spans, || {
            let held = info_span!("held");
            let id = held.id().unwrap();
            let same = spans.clone_span(&id);
            assert!(!spans.try_close(same));
            assert!(spans.try_close(id));
            let outer = info_span!("outer").entered();
            let inner = info_span!("inner").entered();
            // Not in the order that they began in.
            drop(outer);
            info!("a");
            drop(inner);
        });
        assert_eq!(SAID.take().len(), 1);
        let kept = &spans.downcast_ref::<Spans>().unwrap().open;
        assert_eq!(kept.lock().unwrap().spans.len(), 0);
        assert_eq!(kept.lock().unwrap().entered.len(), 0);
    }

    #[test]
    fn a_value_may_say_something_as_it_is_written() {
        struct Loud;
        impl std::fmt::Debug for Loud {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                info!("within");
                f.write_str("loud")
            }
        }
        // One for a scope is not asked for what is said within an event.
        dispatcher::set_global_default(Spans::said_by(say).into()).unwrap();
        let span = info_span!("a", b = ?Loud);
        span.in_scope(|| info!(c = ?Loud, "d"));
        let told = r#"{"message":"d","c":"loud","b":"loud","span":"a"}"#;
        let said = SAID.take();
        assert_eq!(said.last().map(|(_, line)| line.as_str()), Some(told));
    }
}
