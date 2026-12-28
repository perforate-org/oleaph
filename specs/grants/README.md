# `grants`: who may see and change what

Does anyone see or change data they were not allowed to?

## Reading: `grants.qnt`

A query needs two things: the data, and the permissions of whoever asks. Reading the permissions
first would cost an extra round trip. So a query starts at once with the permissions the node read
last. It reads the data and the permissions as of the same moment. If the permissions turn out to be
the ones it used, it returns the answer. If not, it drops the answer and asks again with the new
ones.

The code is `Grants` in `crates/access/gql` and `Queries::look` in `crates/access/query`. The model
is [`grants.qnt`](grants.qnt).

`safety` says that everything a reader is shown existed, and was visible to that reader, at one
moment after the reader asked. So nobody sees data written after they lost access, or data that was
gone before they got it.

A query about a past moment, such as a later query of one transaction, also reads the permissions as
they are now. Data is shown only if both agree.

## Changing: `edits.qnt`

A change made as someone runs with the permissions that the node read last, on the graph of one
moment. If the permissions of that moment are others, nothing is answered or changed, and it runs
again with those. It commits only if the permissions and what it read of the graph are still as they
were. That is one transaction, which [`txn`](../txn/README.md) checks, so here it is one step.

A signed request may arrive any number of times. Its answer is kept along with its change, and is
the answer to every later copy.

The code is `Editor` in `crates/access/query`.

`safety` says that whoever made a change was allowed to at the moment it committed, that no request
takes effect twice, and that no change undoes another it did not see.

## What they leave out

- Whether a query or a change ends. If the permissions kept changing, it would keep starting over.
  The code gives up after a fixed number of tries.
- When an answer that was kept goes. The code drops it a minute after the request's deadline, past
  which the request is refused. The model has no clocks, and so none that differ.
- How long an answer takes. The time may hint that something was hidden.

Instance `two` of `grants.qnt` has two readers and moments up to 6. Instance `pair` of `edits.qnt`
has the requests of two people, twice each, and moments up to 5. The tests in
[`granted.rs`](../../crates/access/query/tests/queries/granted.rs) check the code while the
permissions move between shards, and those in
[`written.rs`](../../crates/access/query/tests/queries/granted/written.rs) and
[`led.rs`](../../crates/access/query/tests/queries/edits/led.rs) check the changes.
