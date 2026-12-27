/** Why the server did not do what was asked. */
export class SearchError extends Error {
  override readonly name = "SearchError";
  /** The HTTP status: 404 where there is no such index, 401 without a key that holds. */
  readonly status: number;

  constructor(status: number, detail: string) {
    super(detail);
    this.status = status;
  }

  /** What `response`, which is no success, says of why. */
  static async of(response: Response): Promise<SearchError> {
    const text = await response.text();
    return new SearchError(response.status, detailOf(text) ?? `the server answered ${response.status}`);
  }
}

/** The detail of the problem (RFC 9457) that `text` may be: a proxy answers otherwise. */
function detailOf(text: string): string | undefined {
  try {
    const problem: unknown = JSON.parse(text);
    const has = typeof problem === "object" && problem !== null && "detail" in problem;
    return has && typeof problem.detail === "string" ? problem.detail : undefined;
  } catch {
    return undefined;
  }
}
