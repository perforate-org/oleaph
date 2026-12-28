# What backs the promises

<!-- Written by docs/check.sh --update. Do not edit. -->

These pages promise things. Here is what each promise rests on:

- **Proof**: a computer checked a proof that covers every case. What the proof takes for granted is
  in [`lean`](../lean/README.md).
- **Model**: tools looked for a counterexample in a [model](../specs/README.md) of the protocol,
  with a few nodes and a few steps. The model is not the code.
- **Test**: a test of the code checks examples.
- **Nothing yet**: the promise is what Oleaph is meant to do, and nothing here shows that it does.

A promise can say more than what backs it. The links show what was checked exactly. Only the pages
below are covered so far.

## [Byzantine fault tolerant spaces](bft.md)

| Promise | Backed by |
| --- | --- |
| With `3f + 1` members, the data stays correct | Proof: [`agreement`](../lean/Dag/Theorems.lean); Proof: [`one_ledger`](../lean/Dag/Theorems.lean) |
| available even if up to `f` of them stop, lie or sign two different things | Proof: [`commits_never_end`](../lean/Dag/Theorems.lean); Proof: [`every_slot_is_decided`](../lean/Dag/Theorems.lean) |
| The last word of a `member` line is the operator, who can have only one seat. | Model: [`chained`](../specs/registry/registry.qnt); Test: [`a_committee_seats_recorded_nodes_of_operators_apart`](../crates/meta/tests/global.rs) |
| The ids of the shard and of the space must be new to the meta shard | Test: [`a_chartered_space_takes_only_ids_never_handed_out`](../crates/checks/sim/tests/sim/layout/spaces.rs) |
| A node makes a new vote key for each epoch of each shard and deletes the last one, so that whoever breaks into it later cannot sign a false history in the name of an earlier committee. | Model: [`lasting`](../specs/tenure/tenure.qnt); Model: [`oneLine`](../specs/tenure/tenure.qnt); Test: [`a_key_is_gone_once_its_epoch_is`](../crates/replication/bft/src/dag/member/keyring.rs) |
| A member that was away takes part again once a quorum of its committee has confirmed that it still decides. | Test: [`a_member_takes_the_blocks_it_was_sent_once_its_committee_says_it_stayed`](../crates/replication/bft/src/dag/member/tests/settle.rs) |
| If the committee changed meanwhile, the member follows it to the new one first. | Test: [`a_member_that_lags_takes_no_block_once_its_committee_went_on`](../crates/replication/bft/src/dag/member/tests/settle.rs) |
| A node that would keep its [archive](backup.md) longer than this does not start. | Test: [`a_node_archives_a_bft_shard_no_longer_than_its_charter_lets_it`](../crates/node/tests/console/archive.rs) |
| Once there is such a line, only the principals these lines name may write. | Test: [`only_a_writer_writes_and_a_forgery_leaves_no_trace`](../crates/replication/bft/src/replica/ledger/tests.rs) |
| Past the limit, the shard that takes the most writes keys into files under `<dir>` | Test: [`the_ledger_that_holds_the_most_lets_some_go`](../crates/replication/bft/src/replica/ledger/allowance.rs) |
| where a node keeps its keys changes no hash and no proof. | Test: [`members_whose_nodes_allow_them_less_memory_go_on_as_the_others`](../crates/replication/bft/src/dag/member/tests.rs); Test: [`no_one_can_tell_where_a_ledger_keeps_its_keys`](../crates/replication/bft/src/replica/ledger/tests/filed.rs) |
| It starts from the first committee in the charter, and follows the changes that each committee signed over to the next. | Model: [`oneLine`](../specs/tenure/tenure.qnt); Test: [`a_client_given_a_charter_follows_the_committee_on_when_it_no_longer_answers`](../crates/access/client/src/client/anchor.rs) |
| Without a charter, reads and writes of the space fail. | Test: [`a_charter_makes_a_bft_space_clients_are_routed_to`](../crates/node/tests/console.rs) |
| hands it to `f + 1` members, so that no single one can change it or make up the answer | Model: [`clientsBelieveOnlyTheTruth`](../specs/attest/attest.qnt); Test: [`a_member_cannot_lie_about_a_write`](../crates/access/client/src/client/tests/signed.rs) |
| When a member stops, the writes it held go to another | Test: [`a_member_that_answers_nothing_for_a_while_is_handed_writes_only_now_and_then`](../crates/access/client/src/client/tests/signed.rs) |
| No more members than the faults it survives may keep their old vote key. | Test: [`a_change_lets_no_more_seats_keep_their_key_than_may_be_faulty`](../crates/replication/bft/src/committee.rs) |
| A new member starts with the same charter and catches up from the others. | Model: [`helped`](../specs/settle/settle.qnt) |
| It checks each record it reads by one member's proof, or by `f + 1` members that agree. | Model: [`clientsBelieveOnlyTheTruth`](../specs/attest/attest.qnt); Test: [`a_lying_member_is_outvoted`](../crates/access/client/src/client/tests.rs); Test: [`one_member_s_proof_answers_a_read`](../crates/access/client/src/client/tests.rs) |
| A record with a serial replaces the last one only if its serial is higher. | Model: [`advancing`](../specs/registry/registry.qnt); Test: [`an_operator_says_where_its_node_listens`](../crates/meta/tests/global.rs) |
| Only recorded nodes can sit on a committee, one for each operator. | Model: [`chained`](../specs/registry/registry.qnt); Test: [`a_committee_seats_recorded_nodes_of_operators_apart`](../crates/meta/tests/global.rs) |
| A committee that does not meet it is not recorded, except when the same members only change their keys. | Model: [`required`](../specs/registry/registry.qnt); Test: [`a_committee_meets_what_the_registry_requires`](../crates/meta/tests/global.rs); Test: [`a_committee_keeps_its_seats_when_the_registry_requires_more_of_others`](../crates/meta/tests/global/renewing.rs) |
| They draw the successor from the standby nodes that meet the requirements | Test: [`a_standby_node_that_fits_replaces_a_member`](../crates/meta/tests/global.rs) |
| endorse the change, and carry it out once a quorum agrees | Model: [`consentedTo`](../specs/registry/registry.qnt) |
| It completes even if up to `f` members stop or lie, as long as the others can reach each other in time. | Proof: [`changes_complete`](../lean/Dag/Theorems.lean); Test: [`a_change_that_a_member_far_away_must_consent_to_completes`](../crates/replication/bft/src/dag/member/tests/change.rs) |
| the members renew their keys when the key period ends | Test: [`the_same_committee_goes_on_under_other_keys_once_its_term_is_over`](../crates/meta/tests/global/renewing.rs) |
| A member that lost its vote key gets its seat back through the key it posted to the registry. | Model: [`seatedOnce`](../specs/registry/registry.qnt); Test: [`a_member_that_lost_its_key_goes_on_under_the_one_it_pledged`](../crates/meta/tests/global/renewing.rs) |
