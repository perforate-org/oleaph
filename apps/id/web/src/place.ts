/** Which app is at a host: what the server of this page says, never another page. */

/** A space, and its app, as `/.well-known/oleaph-place` names them. */
export interface Place {
  readonly space: string;
  readonly app: string;
}

/** The place that `text` names. */
export function placeIn(text: string): Place | undefined {
  const [, space, app] = /^([^/\s]+)\/([^/\s]+)$/.exec(text) ?? [];
  return space === undefined || app === undefined ? undefined : { space, app };
}

/**
 * The app at `host`, as the browser writes one, or the one of this page: none
 * where the server knows of none.
 */
export async function placeAt(host?: string): Promise<Place | undefined> {
  const query = host === undefined ? "" : `?host=${host}`;
  const answer = await fetch(`/.well-known/oleaph-place${query}`, { cache: "no-store" });
  if (answer.status === 404) {
    return undefined;
  }
  if (!answer.ok) {
    throw new Error(`the server answers ${answer.status}`);
  }
  return placeIn(await answer.text());
}

/**
 * Whether who sees a cookie of the one domain may see it of the other too: one lies
 * within the other, so both know already that their visitor is the same.
 */
export function shareCookies(one: string, other: string): boolean {
  return one === other || one.endsWith(`.${other}`) || other.endsWith(`.${one}`);
}
