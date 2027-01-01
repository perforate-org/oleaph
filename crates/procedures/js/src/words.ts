/// <reference path="./host.d.ts" />

/** The words an app gives on whom a session key speaks for. */

import * as wordsHost from "oleaph:db/words@0.1.0";

import { hosted } from "./build.ts";
import { asking } from "./refused.ts";

const host = hosted(wordsHost);

/**
 * An app's word that a session key speaks for a person, to the apps of one
 * space that takes the app's sign-ins (`sign-ins`), until a time.
 *
 * Each session key has one word at most: who stays signed in longer has a word
 * on another key.
 */
export type Word = {
  /**
   * The space it is for: what comes before the `/` in what
   * `GET /.well-known/oleaph-place` at its app's origin answers.
   */
  readonly audience: string;
  /**
   * The person, by 32 bytes that the app drew at random for them and that space
   * alone, so that no two spaces can tell that someone is the same. The
   * space's apps know them by a principal made of it.
   */
  readonly person: Uint8Array;
  /** The session key, as `encodedKey` of `@oleaph/signer` writes it. */
  readonly key: Uint8Array;
  /** When it ends, in milliseconds since the Unix epoch: two days from now at most. */
  readonly until: bigint;
};

/**
 * Gives `word`, which the space it is for finds among the app's keys: what
 * `withdrawWord` takes it back by. An app holds no secret key with which to sign
 * people in, as every replica of its shard runs it, so whoever holds the session
 * key signs their requests to that space's apps themselves.
 */
export function giveWord({ audience, person, key, until }: Word): Uint8Array {
  return asking(() => host.give({ audience, person, key, until }));
}

/**
 * Takes back the word that `giveWord` answered `id` for, which the space it is
 * for stops taking within seconds: whether it stood until then.
 */
export function withdrawWord(id: Uint8Array): boolean {
  return asking(() => host.withdraw(id));
}
