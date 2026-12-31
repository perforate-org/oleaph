# `pages`: cached pages of apps

Is a cached page ever older than what the visitor should see?

A node keeps the pages that an app drew, and serves them again. The app names what each page shows
with _tags_. A tag is a number in the app's own data, and changing what the tag stands for gives it
a new number in the same commit. Before the node serves a page, it reads the numbers again, and
which version of the app is installed. If anything differs, it draws the page again.

An app may instead say that a page shows all that was read as it was drawn. The leaders of the
shards then watch that, and the node asks them whether any of it changed. How is the model
[`once.qnt`](../live/once.qnt); here, that is one more tag, whose number every change makes a new
one. Such a page is not kept on the disk, since the watches do not outlast the node.

The node also keeps the pages on its disk, so they outlast a restart. It checks a page from the disk
like any other.

The code is `pages/slot.rs` in `crates/access/http`. The model is [`pages.qnt`](pages.qnt).

## What it checks

| Invariant | Meaning |
| --- | --- |
| `current` | all that a page shows was true when the visitor came, or became true later |
| `ofVersion` | a page was drawn by a version of the app that calls ran when the visitor came, or later |
| `own` | a page that is not for everybody is shown only to the visitor it was drawn for |
| `keptForAll` | only pages for everybody are kept |
| `noneLeft` | nobody waits for a drawing that is not running |

## Rules behind this

- A visitor never joins a check or a drawing that began before that visitor came. What it read may
  be too old.
- The page to keep is drawn from a request that contains only the address. So nothing of one visitor
  can appear in it, whatever the app reads.
- While only some people get a new version of the app, the pages of each version are kept apart. A
  node may learn late who gets which. A visitor may then see a page of the other version, but never
  one of a version that nobody gets any more.
- A tag's new number is one it never had. The data of an app may go back to an earlier state, for
  example after a crash of all its members. If changes only added one, a page on the disk that shows
  a lost change could match the number again after another change.

## The one exception

If drawing fails, the node serves the page it has, though it may be old. `safety` leaves this case
out.

Instance `two` has one address, two visitors, two tags, three changes and two new versions of
the app, each of which some people may get first.
