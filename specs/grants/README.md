# `grants`: who may see what

Is anyone shown data they were not allowed to see?

A query needs two things: the data, and the permissions of whoever asks. Reading the permissions
first would cost an extra round trip. So a query starts at once with the permissions the node read
last. It reads the data and the permissions as of the same moment. If the permissions turn out to be
the ones it used, it returns the answer. If not, it drops the answer and asks again with the new
ones.

The code is `Grants` in `crates/access/gql` and `Queries::look` in `crates/access/query`. The model
is [`grants.qnt`](grants.qnt).

## What it checks

`safety` says that everything a reader is shown existed, and was visible to that reader, at one
moment after the reader asked. So nobody sees data written after they lost access, or data that was
gone before they got it.

A query about a past moment, such as a later query of one transaction, also reads the permissions as
they are now. Data is shown only if both agree.

## What it leaves out

- Whether a query ends. If the permissions kept changing, it would keep starting over. The code
  gives up after a fixed number of tries.
- How long an answer takes. The time may hint that something was hidden.

Instance `two` has two readers and moments up to 6. The tests in
[`granted.rs`](../../crates/access/query/tests/queries/granted.rs) check the code while the
permissions move between shards.
