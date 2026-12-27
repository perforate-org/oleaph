# `pages`: cached pages of apps

Is a cached page ever older than what the visitor should see?

A node keeps the pages that an app drew, and serves them again. The app names what each page shows
with _tags_. A tag is a number in the app's own data, and changing what the tag stands for adds one
to it in the same commit. Before the node serves a page, it reads the numbers again, and which
version of the app is installed. If anything differs, it draws the page again.

The code is `pages/slot.rs` in `crates/access/http`. The model is [`pages.qnt`](pages.qnt).

## What it checks

| Invariant | Meaning |
| --- | --- |
| `current` | a page shows every change that was answered before the visitor came |
| `ofVersion` | a page was drawn by a version of the app installed when the visitor came, or later |
| `own` | a page that is not for everybody is shown only to the visitor it was drawn for |
| `keptForAll` | only pages for everybody are kept |
| `noneLeft` | nobody waits for a drawing that is not running |

## Rules behind this

- A visitor never joins a check or a drawing that began before that visitor came. What it read may
  be too old.
- The page to keep is drawn from a request that contains only the address. So nothing of one visitor
  can appear in it, whatever the app reads.

## The one exception

If drawing fails, the node serves the page it has, though it may be old. `safety` leaves this case
out.

Instance `two` has one address, two visitors, two tags, two changes and two new versions of the app.
