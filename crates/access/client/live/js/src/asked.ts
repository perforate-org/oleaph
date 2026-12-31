/** What is followed: a request that only reads, as `fetch` would send it. */

/** A request. It is a `GET` unless it says another method. */
export interface Asked {
  readonly path: string;
  readonly method?: string;
  readonly headers?: Readonly<Record<string, string>>;
  readonly body?: string;
}

/** Who signs requests: a `Signer` of `@oleaph/signer`, for one. */
export interface Signs {
  request(input: string | URL, init?: RequestInit): Promise<Request>;
}

/** How long before a signature expires another takes its place, in milliseconds. */
const EARLY = 60_000;

/** The least time between two signatures of one request. */
const SOONEST = 1_000;

/** A request with the headers it is sent with. */
export interface Ready {
  readonly asked: Asked;
  /** In how many milliseconds it is to be signed again, if it is signed. */
  readonly again: number | undefined;
}

/** `asked` of the server at `origin`, signed by `by` if there is one. */
export async function ready(asked: Asked, origin: string, by: Signs | undefined): Promise<Ready> {
  if (by === undefined) {
    return { asked, again: undefined };
  }
  const { path, method = "GET", headers, body } = asked;
  const signed = await by.request(new URL(path, origin), {
    method,
    ...(headers === undefined ? {} : { headers }),
    ...(body === undefined ? {} : { body }),
  });
  const expiry = Number(signed.headers.get("oleaph-expiry"));
  const left = expiry - Date.now() - EARLY;
  return {
    asked: { ...asked, headers: Object.fromEntries(signed.headers) },
    again: Number.isFinite(left) ? Math.max(left, SOONEST) : undefined,
  };
}

/** The query `text` with `parameters` to the graph of `space`, in `language`. */
export function query(language: "gql" | "sql", space: string, text: string, parameters: unknown): Asked {
  return {
    path: `/${encodeURIComponent(space)}/_${language}`,
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify({ query: text, parameters }),
  };
}
