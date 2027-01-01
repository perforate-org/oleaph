# @oleaph/id

Signs the visitors of a page in with Oleaph ID, and gives the page a `Signer` of
[`@oleaph/signer`](../../../crates/access/http/js/README.md) that sends its requests as them.

```ts
import { OleaphId } from "@oleaph/id";

const id = new OleaphId({ url: "https://id.example" });

let signer = await id.signedIn();
button.onclick = async () => {
  signer ??= await id.signIn();
  const answer = await signer.fetch("/notes", { method: "POST", body: "milk" });
};
```

- `signIn()` opens a window, in which the visitor sees the domain of the page and says who they
  are. Call it straight from a click. It throws `Cancelled` where they close the window.
- The window takes your colour and your logo, and shows the domain of your page all the same:
  `new OleaphId({ url, brand: { color: "#0f766e", logo: "/logo.svg" } })`.
- `signedIn()` is who signed in on this page before, until the word of Oleaph ID on them ends, a
  day later.
- `signOut()` has the servers of the space take the signer's requests no more, and forgets it.

The operator of the space has it take the word of the app first, by the setting `sign-ins`. Each
space knows a person by a number of its own, and no two spaces can tell by it that their visitor is
the same.
