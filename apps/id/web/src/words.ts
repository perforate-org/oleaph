/** What the pages say, in the language of the browser. */

const ENGLISH = {
  tongue: "en",
  title: "Oleaph ID",
  signIn: "Sign in",
  goOn: "Continue",
  goOnWithPasskey: "Continue with a passkey",
  makeAccount: "Create an account",
  tryAgain: "Use the new passkey",
  sameAccount: "Continue as the same account",
  otherAccount: "Start a new account",
  sameService: "The same service as",
  cancel: "Cancel",
  askedByNobody: "Open this window from the page you want to sign in to.",
  unknownPlace: "This page cannot be signed in to.",
  passkey: "Passkey",
  browser: "Browser",
  recovery: "Recovery code",
  thisOne: "This one",
  since: "Since",
  lastUsed: "Last used",
  signOut: "Sign out",
  signOutEverywhere: "Sign out everywhere",
  remove: "Remove",
  ways: "Ways to sign in",
  addPasskey: "Add a passkey",
  addDevice: "Add another device",
  makeCode: "Create a recovery code",
  useCode: "Use a recovery code",
  nextPasskey: "Add a passkey to sign in with from now on.",
  codeIs: "Write this code down. It is shown once.",
  codeField: "Recovery code",
  kept: "I wrote it down",
  openThere: "Open this link on the other device within 10 minutes.",
  copy: "Copy",
  done: "Done",
  joinHere: "Add this device to your account",
  join: "Add",
  keepWhich: "Choose what stays. Everything else is removed, and signed out.",
  keepThese: "Keep these only",
  closeAccount: "Delete the account",
  closing: "Every app will see you as a new person. This cannot be undone.",
  leaveDevice: "Forget this browser",
  lastPasskey: "This is the last passkey. Add another one first.",
  nobody: "No account has this.",
  tooMany: "There is no room for more.",
  gone: "This link is no longer valid.",
  failed: "That did not work. Try again.",
} as const;

export type Words = { readonly [Name in keyof typeof ENGLISH]: string };

const JAPANESE: Words = {
  tongue: "ja",
  title: "Oleaph ID",
  signIn: "ログイン",
  goOn: "続ける",
  goOnWithPasskey: "パスキーで続ける",
  makeAccount: "アカウントを作る",
  tryAgain: "作ったパスキーを使う",
  sameAccount: "同じアカウントで続ける",
  otherAccount: "別のアカウントで始める",
  sameService: "次と同じサービス",
  cancel: "やめる",
  askedByNobody: "ログインしたいページから開いてください。",
  unknownPlace: "このページにはログインできません。",
  passkey: "パスキー",
  browser: "ブラウザ",
  recovery: "復旧コード",
  thisOne: "今使っている方法",
  since: "登録",
  lastUsed: "最後の利用",
  signOut: "ログアウト",
  signOutEverywhere: "すべてログアウト",
  remove: "削除",
  ways: "ログインの方法",
  addPasskey: "パスキーを追加",
  addDevice: "ほかの端末を追加",
  makeCode: "復旧コードを作る",
  useCode: "復旧コードを使う",
  nextPasskey: "これから使うパスキーを追加してください。",
  codeIs: "このコードを書き留めてください。表示は 1 回だけです。",
  codeField: "復旧コード",
  kept: "書き留めた",
  openThere: "10 分以内に、ほかの端末でこのリンクを開いてください。",
  copy: "コピー",
  done: "完了",
  joinHere: "この端末をアカウントに追加",
  join: "追加",
  keepWhich: "残すものを選んでください。ほかは削除し、ログアウトします。",
  keepThese: "これだけ残す",
  closeAccount: "アカウントを削除",
  closing: "どの App からも、新しい人に見えるようになります。元に戻せません。",
  leaveDevice: "このブラウザを忘れる",
  lastPasskey: "最後のパスキーです。先に別のパスキーを追加してください。",
  nobody: "当てはまるアカウントがありません。",
  tooMany: "これ以上は追加できません。",
  gone: "このリンクは、もう使えません。",
  failed: "うまくいきませんでした。もう一度お試しください。",
};

/** The words in the first of `languages` that there are any in. */
export function wordsIn(languages: readonly string[]): Words {
  const known = [ENGLISH, JAPANESE];
  const tongues = languages.map((each) => each.split("-", 1)[0]);
  const found = tongues.flatMap((tongue) => known.filter((words) => words.tongue === tongue));
  return found[0] ?? ENGLISH;
}

export const words = wordsIn(globalThis.navigator?.languages ?? []);

/** `time`, as people write it. */
export function day(time: number): string {
  return new Date(time).toLocaleString(words.tongue, { dateStyle: "medium", timeStyle: "short" });
}
