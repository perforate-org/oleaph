//! The entries of a window, a stretch at a time.

use oleaph_codec::Order;
use oleaph_storage::{KeyValue, Keys, Limit, Span, Spans, View, Window};

use crate::remote::{MOST_SWEPT, Swept};

/// What `window` comes to in a shard that holds `keys`, which `view` is of;
/// `None` when others hold what it begins with. One shard is to hold all of
/// a window that is read from its end.
///
/// # Errors
///
/// When the medium of the keys fails.
pub(super) fn sweep<M: Keys>(
    window: &Window,
    keys: &Spans,
    view: &View<'_, M>,
) -> Result<Option<Swept>, M::Error> {
    let Some((held, rest)) = keys.head(window.span()) else {
        return Ok(None);
    };
    if window.order() == Order::Descending && rest.is_some() {
        return Ok(None);
    }
    let held = Window::new(held, window.order(), window.limit());
    let entries = view.window(&held).map(|entry| {
        let (key, value) = entry?;
        Ok((key.into_owned(), value.into_owned()))
    });
    over(window, entries, rest.as_ref()).map(Some)
}

/// What `window` comes to where `entries` are those of it that the shard
/// holds, in its order, and `rest` is what others do: [`MOST_SWEPT`] bytes at
/// most, but for the entry that comes to more.
///
/// # Errors
///
/// The first of `entries`.
fn over<E>(
    window: &Window,
    entries: impl Iterator<Item = Result<KeyValue, E>>,
    rest: Option<&Span>,
) -> Result<Swept, E> {
    let mut held = Vec::new();
    let mut left = window.limit();
    let mut room = Limit::bytes(MOST_SWEPT);
    for entry in entries {
        let (key, value) = entry?;
        left = left.after(&key, &value);
        room = room.after(&key, &value);
        let next = match window.order() {
            Order::Ascending => [key.as_slice(), &[0]].concat(),
            Order::Descending => key.clone(),
        };
        held.push((key, value));
        if left.is_reached() || room.is_reached() {
            return Ok(Swept::new(held, Some(next)));
        }
    }
    let next = rest.map(|rest| rest.start().to_vec());
    Ok(Swept::new(held, next))
}

#[cfg(test)]
mod tests {
    use std::convert::Infallible;

    use oleaph_codec::Order;
    use oleaph_storage::{End, KeyValue, Limit, Span, Window};

    use super::over;
    use crate::remote::{MOST_SWEPT, Swept};

    fn entry(key: &str) -> KeyValue {
        (key.as_bytes().to_vec(), vec![7; 99])
    }

    /// What a window of `entries` comes to, all of which are read.
    fn swept<const N: usize>(
        entries: [KeyValue; N],
        order: Order,
        limit: Limit,
        rest: Option<&Span>,
    ) -> Swept {
        let span = Span::new("a", End::Before(b"z".to_vec())).unwrap();
        let window = Window::new(span, order, limit);
        let entries = entries.map(Ok::<_, Infallible>);
        let Ok(swept) = over(&window, entries.into_iter(), rest);
        swept
    }

    #[test]
    fn a_sweep_ends_with_its_limit_its_shard_or_its_span() {
        let entries = ["b", "c", "d"].map(entry);
        let others = Span::new("m", End::Before(b"z".to_vec())).unwrap();
        let from = |next: &[u8]| Some(next.to_vec());
        for (limit, rest, count, next) in [
            (Limit::entries(9), None, 3, None),
            (Limit::entries(9), Some(&others), 3, from(b"m")),
            // The second entry is the one that comes to 200 bytes.
            (Limit::bytes(200), Some(&others), 2, from(b"c\0")),
            (Limit::entries(1), Some(&others), 1, from(b"b\0")),
        ] {
            let held = entries.iter().take(count).cloned().collect();
            let found = swept(entries.clone(), Order::Ascending, limit, rest);
            assert_eq!(found, Swept::new(held, next));
        }
    }

    #[test]
    fn a_sweep_back_goes_on_before_the_last_that_it_read() {
        let entries = ["d", "c", "b"].map(entry);
        let some = swept(entries.clone(), Order::Descending, Limit::entries(2), None);
        let two = entries.iter().take(2).cloned().collect();
        assert_eq!(some, Swept::new(two, Some(b"c".to_vec())));
        let all = swept(entries.clone(), Order::Descending, Limit::entries(9), None);
        assert_eq!(all, Swept::new(entries.to_vec(), None));
    }

    #[test]
    fn a_shard_answers_with_no_more_than_it_has_room_for() {
        let half = usize::try_from(MOST_SWEPT >> 1).unwrap();
        let entries = ["b", "c", "d"].map(|key| (key.as_bytes().to_vec(), vec![0; half]));
        let two = entries.iter().take(2).cloned().collect();
        let found = swept(entries, Order::Ascending, Limit::entries(9), None);
        assert_eq!(found, Swept::new(two, Some(b"c\0".to_vec())));
    }
}
