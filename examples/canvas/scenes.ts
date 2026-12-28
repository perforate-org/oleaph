// What the crowd paints, one scene after another: the color each cell is to
// have, by its number in the app's palette.

export const SIDE = 128;
export const CELLS = SIDE * SIDE;

const [INK, GRAY, WHITE, RED, ORANGE, AMBER, CREAM] = [1, 2, 3, 4, 5, 6, 7];
const [GREEN, LIME, TEAL, SKY, BLUE, VIOLET, PINK, BROWN] = [8, 9, 10, 11, 12, 13, 14, 15];

type Scene = (x: number, y: number) => number;

/** Mixes two neighbors of `bands`, checkered, where one turns into the other. */
function dithered(bands: number[], at: number, x: number, y: number): number {
  const place = Math.min(Math.max(at, 0), 0.999) * bands.length;
  const next = place % 1 > (([0, 2, 3, 1][(y % 2) * 2 + (x % 2)] ?? 0) + 1) / 5 ? 1 : 0;
  return bands[Math.min(Math.floor(place) + next, bands.length - 1)] ?? 0;
}

const sunset: Scene = (x, y) => {
  const sea = 82;
  const fromSun = Math.hypot(x - 64, y - 66);
  if (y < sea) {
    if (fromSun < 20) return fromSun < 15 ? CREAM : AMBER;
    const ridge = 74 + 7 * Math.sin(x / 9) + 4 * Math.sin(x / 4 + 2);
    if ((x < 38 || x > 92) && y > ridge) return VIOLET;
    return dithered([BLUE, VIOLET, PINK, ORANGE, AMBER], y / sea, x, y);
  }
  const glitter = Math.abs(x - 64) < 7 + (y - sea) / 3 && (y + Math.floor(x / 5)) % 4 < 2;
  if (glitter) return y < 100 ? CREAM : AMBER;
  return (y * 3 + Math.floor(4 * Math.sin(x / 6))) % 11 < 2 ? SKY : dithered([TEAL, BLUE, BLUE], (y - sea) / 46, x, y);
};

/** Letters of 5 by 7, a row a number. */
const LETTERS: Record<string, number[]> = {
  O: [14, 17, 17, 17, 17, 17, 14],
  L: [16, 16, 16, 16, 16, 16, 31],
  E: [31, 16, 16, 30, 16, 16, 31],
  A: [14, 17, 17, 31, 17, 17, 17],
  P: [30, 17, 17, 30, 16, 16, 16],
  H: [17, 17, 17, 31, 17, 17, 17],
};

const name: Scene = (x, y) => {
  const [size, left, top] = [3, 11, 53];
  const [column, row] = [Math.floor((x - left) / size), Math.floor((y - top) / size)];
  const letter = LETTERS["OLEAPH"[Math.floor(column / 6)] ?? ""];
  if (column >= 0 && column % 6 < 5 && ((letter?.[row] ?? 0) >> (4 - (column % 6))) & 1) return WHITE;
  if (y > 48 && y < 79) return INK;
  const rays = Math.floor(((Math.atan2(y - 64, x - 64) / Math.PI + 1) * 16) % 8);
  return [RED, ORANGE, AMBER, LIME, GREEN, TEAL, BLUE, VIOLET][rays] ?? 0;
};

const night: Scene = (x, y) => {
  if (Math.hypot(x - 92, y - 32) < 16) return Math.hypot(x - 85, y - 28) < 14 ? INK : CREAM;
  const far = 78 + 10 * Math.sin(x / 17) + 3 * Math.sin(x / 5);
  const near = 98 + 7 * Math.sin(x / 11 + 2);
  const [home, roof] = [x > 28 && x < 50 && y > 86 && y < 102, Math.abs(x - 39) < y - 72 && y > 72 && y <= 86];
  if (home) return x > 34 && x < 42 && y > 91 && y < 98 ? AMBER : BROWN;
  if (roof) return RED;
  if (y > near) return (x * 7 + y * 13) % 17 === 0 ? LIME : GREEN;
  if (y > far) return TEAL;
  if ((x * 97 + y * 57 + x * y) % 211 === 0) return WHITE;
  return dithered([INK, INK, BLUE, VIOLET], y / 88, x, y);
};

const rings: Scene = (x, y) => {
  const around = Math.floor(Math.hypot(x - 63.5, y - 63.5) / 7 + Math.atan2(y - 63.5, x - 63.5) / Math.PI / 0.5);
  return [PINK, AMBER, SKY, GRAY, LIME, VIOLET, ORANGE, WHITE][((around % 8) + 8) % 8] ?? 0;
};

export const SCENES = [sunset, name, night, rings].map((scene) =>
  Uint8Array.from({ length: CELLS }, (_, cell) => scene(cell % SIDE, Math.floor(cell / SIDE))),
);
