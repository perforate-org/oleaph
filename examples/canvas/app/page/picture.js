// A picture on a canvas, kept as one node tells it: read whole once, then
// painted as the node tells of strokes. It shows the colors of the cells, or
// who painted each.

export const SIDE = 128;
const COLORS = 16;
/** The bytes of a color: `#rrggbb`. */
const COLOR = 7;
/** The bytes of a cell: its color, how often it was painted, and by whom. */
const CELL = 8;
/** What stands for a cell that nobody known painted. */
const NOBODY = [48, 50, 56];

/** The red, green and blue of a color, as CSS writes it. */
const rgb = (color) => [1, 3, 5].map((at) => Number.parseInt(color.slice(at, at + 2), 16));

/** A color for the painter of this number: those that follow each other are far apart. */
export function hue(painter) {
  if (painter === 0) return NOBODY;
  const [angle, light] = [painter * 137.508, 0.58 + 0.14 * ((painter % 3) - 1)];
  return [0, 8, 4].map((from) => {
    const at = (from + angle / 30) % 12;
    return Math.round(255 * (light - 0.65 * Math.min(light, 1 - light) * Math.max(-1, Math.min(at - 3, 9 - at, 1))));
  });
}

export class Picture {
  /** The colors one may paint in, as CSS writes them. */
  palette = [];
  #context;
  #pixels;
  #counts = new Uint32Array(SIDE * SIDE);
  #colors = new Array(SIDE * SIDE).fill(NOBODY);
  #painters = new Uint32Array(SIDE * SIDE);
  #base;
  /** The principals of the painters, by their numbers. */
  #named = [undefined];
  #naming;
  #layer = "picture";
  #singled;
  #changed = false;

  /** Shows on `canvas` what the app at `base` tells, and calls `told` once it is shown whole. */
  constructor(canvas, base, told = () => {}) {
    canvas.width = canvas.height = SIDE;
    this.#context = canvas.getContext("2d");
    this.#pixels = this.#context.createImageData(SIDE, SIDE);
    this.#base = new URL(base, location.href);
    this.#follow(told);
    const draw = () => {
      if (this.#changed) this.#context.putImageData(this.#pixels, 0, 0);
      this.#changed = false;
      requestAnimationFrame(draw);
    };
    draw();
  }

  /** Shows the "picture", or its "painters". */
  show(layer) {
    this.#layer = layer;
    this.#repaint();
  }

  /** Has the cells of all painters but this one stand back, or of none. */
  single(painter) {
    if (painter === this.#singled) return;
    this.#singled = painter;
    this.#repaint();
  }

  /** The number of who painted `cell` last: 0 if nobody known did. */
  painter(cell) {
    return this.#painters[cell];
  }

  /** How many cells hold what `painter` painted. */
  cells(painter) {
    return this.#painters.reduce((cells, other) => cells + (other === painter), 0);
  }

  /** The principal of `painter`, whose key signed what they painted. */
  async name(painter) {
    while (this.#named.length <= painter) {
      this.#naming ??= this.#ask().finally(() => (this.#naming = undefined));
      await this.#naming;
    }
    return this.#named[painter];
  }

  /** The number of the painter of this principal: 0 if they painted nothing that is still here. */
  async number(principal) {
    await this.name(this.#painters.reduce((last, painter) => Math.max(last, painter), 0));
    return Math.max(0, this.#named.indexOf(principal));
  }

  /** Paints `cell`, unless it was painted since the `count`-th time. */
  paint({ cell, color, count, painter }) {
    if (count < this.#counts[cell]) return;
    this.#counts[cell] = count;
    this.#colors[cell] = rgb(color);
    this.#painters[cell] = painter;
    this.#put(cell);
  }

  #put(cell) {
    const painter = this.#painters[cell];
    const shown = this.#layer === "picture" ? this.#colors[cell] : hue(painter);
    const back = this.#layer === "painters" && this.#singled !== undefined && this.#singled !== painter;
    this.#pixels.data.set([...shown, back ? 40 : 255], cell * 4);
    this.#changed = true;
  }

  #repaint() {
    for (let cell = 0; cell < SIDE * SIDE; cell += 1) this.#put(cell);
  }

  /** Asks who the painters are that it knows no principals of. */
  async #ask() {
    const answer = await fetch(new URL(`painters?after=${this.#named.length - 1}`, this.#base));
    const named = answer.ok ? await answer.json() : [];
    if (named.length === 0) throw new Error("no such painter");
    this.#named.push(...named);
  }

  /** Listens first and reads the picture then, so that no stroke falls in between. */
  #follow(told) {
    const socket = new WebSocket(Object.assign(new URL("live", this.#base), { protocol: "ws:" }));
    socket.onmessage = ({ data }) => this.paint(JSON.parse(data));
    socket.onopen = async () => {
      try {
        this.#read(await (await fetch(new URL("picture", this.#base))).arrayBuffer());
        told();
      } catch {
        socket.close();
      }
    };
    // The node is away: it may be back soon.
    socket.onclose = () => setTimeout(() => this.#follow(told), 500);
  }

  #read(whole) {
    const colors = new TextDecoder().decode(new Uint8Array(whole, 0, COLORS * COLOR));
    this.palette = Array.from({ length: COLORS }, (_, at) => colors.slice(at * COLOR, (at + 1) * COLOR));
    const cells = new DataView(whole, COLORS * COLOR);
    this.#counts.fill(0);
    for (let cell = 0; cell < SIDE * SIDE; cell += 1) {
      const held = cells.getUint32(cell * CELL, true);
      const painter = cells.getUint32(cell * CELL + 4, true);
      this.paint({ cell, color: this.palette[held & 0xff], count: held >>> 8, painter });
    }
  }
}
