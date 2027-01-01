/**
 * How the window looks for the app that asks: in its colour and with its logo. The
 * page that opens the window says these, and nothing vouches for them, so they
 * never stand in for its domain.
 */

/** What a page says of how the window is to look, each part only if it can be used. */
export interface Brand {
  /** The colour of the main button, as `#rrggbb`. */
  readonly color?: string;
  readonly logo?: Blob;
}

/** The most bytes of a logo. */
const LARGEST = 256 * 1024;

/** What of `said`, the words of another page, can be used. */
export function brandOf(said: unknown): Brand {
  const { color, logo } = (said ?? {}) as { color?: unknown; logo?: unknown };
  return {
    ...(typeof color === "string" && /^#[0-9a-f]{6}$/i.test(color) ? { color } : {}),
    ...(logo instanceof Blob && logo.type.startsWith("image/") && logo.size <= LARGEST
      ? { logo }
      : {}),
  };
}

/** What is read best on `color`: the one of black and white that stands out more (WCAG 2). */
export function inkOn(color: string): "#000000" | "#ffffff" {
  const [red = 0, green = 0, blue = 0] = [1, 3, 5].map((at) => {
    const part = Number.parseInt(color.slice(at, at + 2), 16) / 255;
    return part <= 0.04045 ? part / 12.92 : ((part + 0.055) / 1.055) ** 2.4;
  });
  const luminance = 0.2126 * red + 0.7152 * green + 0.0722 * blue;
  return (luminance + 0.05) ** 2 > 1.05 * 0.05 ? "#000000" : "#ffffff";
}

/** Has the page look as `brand` says: its logo, if it has one that the browser can show. */
export async function wear({ color, logo }: Brand): Promise<HTMLImageElement | undefined> {
  if (color !== undefined) {
    const { style } = document.documentElement;
    style.setProperty("--first", color);
    style.setProperty("--on-first", inkOn(color));
  }
  if (logo === undefined) {
    return undefined;
  }
  const image = new Image();
  image.className = "logo";
  image.alt = "";
  image.src = URL.createObjectURL(logo);
  return image.decode().then(
    () => image,
    () => undefined,
  );
}
