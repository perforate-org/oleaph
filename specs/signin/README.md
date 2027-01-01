# `signin`: signing in with an app that vouches for people

Can an app vouch for who someone is, as Oleaph ID does, so that no one ever speaks as someone else?

The app, called an *issuer*, checks who someone is. It then records that a session key speaks for that
person in one space until a moment. This record is the issuer's *word*. The committee of the issuer's
shard vouches for it, as for all of its state. The session key signs each request, which carries the
word. The shard takes it once it was brought the proof of that word, and remembers so until the word
ends.

One issuer in the model is honest. The other is an operator's own sign-in, which the space may trust
too and which may record anything. An adversary sees every word, proof and request, and sends them as
often as it likes, a request also under another word. It cannot sign with a key that it does not hold,
or forge a proof.

The model is [`signin.qnt`](signin.qnt).

## What it checks

| Invariant | Meaning |
| --- | --- |
| `noneSpeaksForAnother` | a caller whom the honest issuer vouches for is the one who signed |
| `noneSpeaksUnawares` | no one is signed in as someone else without knowing, and then writes into their account |
| `allVouchedFor` | each caller has a word for this space, which had not ended |
| `outStaysOut` | no key speaks under a word once the shard heard that it was taken back, or while its issuer is not trusted |
| `keysTellNothing` | the honest issuer gives a key one word, so that two spaces cannot tell a person by their key |

## The code it models

| Model | Code |
| --- | --- |
| `Word` | `oleaph_crypto::Word` |
| `words`, `withdrawn` | the leaves of the issuer's app, `oleaph_storage::Given` |
| `trusted` | `oleaph_storage::SignIns`, as `Install::SignIns` sets them |
| `kept`, `ended`, `bring`, `hear`, `leave`, `forget` | `Words` of `crates/replication/bft/src/replica/rules/apps/words.rs` |
| `speak` | `Words::trusting`, and `SignedRequest::verify` |
| who brings what to which shard | `crates/access/client/src/client/hearing.rs` |

A crash fault tolerant space keeps no words. Its nodes look at the issuer's record themselves, and at
what people who signed out left in the space (`crates/access/client/src/client/hearing/takes.rs`).

## Rules that are easy to miss

- **What a key signs names the caller.** Otherwise someone could have another person's key speak for
  themselves, send that person's request on under this word, and read what it wrote into their own
  account.
- **A shard remembers that a word was taken back until the word ends.** The proof of the word checks
  out for as long, as a committee vouches for every state its shard went through.
- **That memory moves with the keys**, and is never what goes when a shard has no room.
- **A key gets one word.** Whoever stays signed in for longer gets another word for a new key.
  Taking back the word is then enough to be rid of the key.
- **A shard takes a sign-out from a key only for a word that it knows.** Otherwise anyone could fill
  it with words that nobody gave.
- **A caller is made of the issuer and the person.** An operator's issuer can name only people of
  its own.

## What it leaves out

- How an issuer checks who someone is.
- Whether the shard hears that a word was taken back. Until it does, a key speaks at most until its
  word ends, by the shard's clock. A proof that is older than ten minutes is not taken, so a word
  that a shard did not hear of by then cannot be brought any more.
- Clocks after a move of keys. The model assumes that the clock of the new owner is not behind the
  old one's.

Runs are not replayed against the code.
