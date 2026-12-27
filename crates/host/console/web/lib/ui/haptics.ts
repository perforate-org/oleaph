// Haptic feedback for selections, gestures and results.

import { type HapticImpact, type HapticNotification, Haptics, isAvailable } from "nsh/mobile";

/** Plays the platform's selection-change feedback. Silent where haptics are unavailable. */
export function selectionHaptic(): void {
  if (!isAvailable) return;
  Haptics.selection();
}

/** Plays the platform's impact feedback: a swipe threshold, a thumb at an end, a drop. Silent
 * where haptics are unavailable. */
export function impactHaptic(style: HapticImpact = "medium"): void {
  if (!isAvailable) return;
  Haptics.impact(style);
}

/** Plays the platform's outcome feedback for a finished task (`success` or `error`).
 * Silent where haptics are unavailable. */
export function notificationHaptic(kind: HapticNotification = "success"): void {
  if (!isAvailable) return;
  Haptics.notification(kind);
}
