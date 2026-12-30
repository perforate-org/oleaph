// How far a version of an app is on its way to everybody.
import type { Failed, Rollout, Step } from "./api";
import { lasting } from "./nodes";
import type { Health } from "./spaces";

/** Who gets the version while it is at a step, in words. */
export function reach({ share }: Pick<Step, "share">): string {
  return share === 0 ? "Shadow" : `${share / 100}%`;
}

/** So many `seconds`, in few letters. */
function brief(seconds: number): string {
  const units = [
    [86_400, "d"],
    [3_600, "h"],
    [60, "min"],
  ] as const;
  const [size, unit] = units.find(([long]) => seconds % long === 0) ?? [1, "s"];
  return `${seconds / size} ${unit}`;
}

/** What comes after the last step. */
const EVERYBODY = "Everyone";

/** A step as it is drawn. */
export interface Stage {
  readonly label: string;
  /** How long it takes: nothing for the end, which stays. */
  readonly note: string;
  /** How much of its time is over, from 0 to 1. */
  readonly part: number;
  readonly place: "past" | "current" | "ahead";
}

/** Each step of `rollout`, at `now`, and the end. */
export function stagesOf(rollout: Rollout, now: number): readonly Stage[] {
  const over = (step: Step, nth: number) => {
    if (nth !== rollout.at) {
      return nth < rollout.at ? 1 : 0;
    }
    // One that is held says no more than that it is there.
    return rollout.over === null ? 0.5 : 1 - Math.min(Math.max((rollout.over - now) / (step.lasts * 1000), 0), 1);
  };
  const place = (nth: number): Stage["place"] =>
    nth === rollout.at ? "current" : nth < rollout.at ? "past" : "ahead";
  return [
    ...rollout.steps.map((step, nth) => ({
      label: reach(step),
      note: brief(step.lasts),
      part: over(step, nth),
      place: place(nth),
    })),
    { label: EVERYBODY, note: "", part: 0, place: "ahead" },
  ];
}

/** Who gets the version after the step it is at. */
export function nextOf({ steps, at }: Rollout): string {
  const step = steps[at + 1];
  return step === undefined ? EVERYBODY : reach(step);
}

/** When it goes there, at `now`. */
export function when({ over }: Rollout, now: number): string {
  if (over === null) {
    return "When resumed";
  }
  return over <= now ? "Now" : `In ${lasting(over - now)}`;
}

/** Whether it goes on, and whether the version before does well. */
export function going({ over, others }: Rollout): Health {
  if (over !== null) {
    return { tone: "ok", word: "Rolling out" };
  }
  return { tone: "warn", word: others === "worse" ? "Held · live version failing" : "Held" };
}

/** `count` people, in words. */
export function people(count: number): string {
  return `${count.toLocaleString("en-US")} ${count === 1 ? "person" : "people"}`;
}

/** Whom the versions failed, in words. */
export function failing({ new: got, old, shadow }: Failed): string {
  return `Failed ${people(got + shadow)}, live version ${people(old)}`;
}
