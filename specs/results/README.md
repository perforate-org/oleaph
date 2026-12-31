# `results`: kept results of an app's functions

Is a call ever given a result that is not what the function would come to on the data the call sees?

A node keeps the results of the functions that an app names (`Cache`), and gives them to later
calls. It drops a result as soon as something that the function read changes. A function may use the
result of another one.

There is no code yet: this model comes first. It is [`results.qnt`](results.qnt).

## What it checks

| Invariant | Meaning |
| --- | --- |
| `exact` | a call is given what the function comes to on the version and at the moment that the call sees |
| `current` | whatever is kept would be right for a call that began now |

## Rules behind this

- A result is dropped in the step that applies the write. So one that is kept stands for every
  version from its own up to the newest, and only for calls that see no older one.
- A call that computes while the data changes gets its result, but the node keeps it only if it
  remembers all changes since, and none touches what was read. Otherwise an old result would arrive
  late and stay.
- A value may go at a set time. So a result notes the moment it was computed at, and the moment that
  the first of its values goes. It is given only to calls between the two. The first of them matters
  too: a call that began before a value went still sees it.
- A result that was made from another one notes what that came to, not what that read. Whoever asks
  for it asks for the other first, and compares. If the other comes to the same as before, the
  result stands.
- A replica that is sent a whole state does not learn what changed. It drops everything.
- Each version of the app has its own results.

Any result may be dropped at any time, so the model says nothing about which one makes room.

Instance `two` has two calls, two keys, two functions of which one uses the other, four changes,
three moments and two new versions of the app.
