# `signin`: signing in with an app that vouches for people

Can an app vouch for who someone is, as Oleaph ID does, so that no one ever speaks as someone else?

The app, called an *issuer*, checks who someone is. It then records that a session key speaks for that
person in one space until a moment. This record is a *pass*. The committee of the issuer's shard
vouches for it, as for all of its state. The session key signs each request. The first one brings
the pass with its proof, and the shard remembers whom the key speaks for.

One issuer in the model is honest. The other is an operator's own sign-in, which the space may trust
too and which may record anything. An adversary sees every pass and proof, and shows them as often
as it likes. It cannot sign with a key that it does not hold, or forge a proof.

The model is [`signin.qnt`](signin.qnt). It comes before the code: no shard takes a pass yet.

## What it checks

| Invariant | Meaning |
| --- | --- |
| `noneSpeaksForAnother` | a caller whom the honest issuer vouches for is the one who signed |
| `noneSpeaksUnawares` | no one is signed in as someone else without knowing, and then writes into their account |
| `allVouchedFor` | each caller has a pass for this space, which had not ended |
| `outStaysOut` | a key speaks no more once the shard heard that it was signed out, or while its issuer is not trusted |
| `keysTellNothing` | the honest issuer gives no key passes for two spaces, so that two spaces cannot tell a person by their key |

## Rules that are easy to miss

- **Only the holder of a session key may show its pass.** Otherwise an operator's issuer could say
  that someone else's key speaks for the operator, and the person would write into the operator's
  account.
- **A shard remembers that a key was signed out until its last pass ends.** The proof of an old pass
  checks out for as long, as a committee vouches for every state its shard went through.
- **That memory moves with the keys.** A shard that takes over a range of keys also drops the sessions
  that it kept from before, if they were signed out since.
- **A caller is made of the issuer and the person.** An operator's issuer can name only people of its
  own.

## What it leaves out

- How an issuer checks who someone is.
- Whether a farewell arrives. Until it does, a key speaks at most until its pass ends, by the shard's
  clock.
- Clocks after a move of keys. The model assumes that the clock of the new owner is not behind the
  old one's.

Runs are not replayed against the code.
