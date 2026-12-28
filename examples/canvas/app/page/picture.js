// A picture on a canvas, kept as one node tells it: read whole once, then
// painted as the node tells of strokes.

export const SIDE = 128;
const COLORS = 16;
/** The bytes of a color: `#rrggbb`. */
const COLOR = 7;

export class Picture {
  /** The colors one may paint in, as CSS writes them. */
  palette = [];
  #context;
  #pixels;
  #counts = new Uint32Array(SIDE * SIDE);
  #changed = false;

  /** Shows on `canvas` what the app at `base` tells, and calls `told` once it is shown whole. */
  constructor(canvas, base, told = () => {}) {
    canvas.width = canvas.height = SIDE;
    this.#context = canvas.getContext("2d");
    this.#pixels = this.#context.createImageData(SIDE, SIDE);
    this.#follow(new URL(base, location.href), told);
    const draw = () => {
      if (this.#changed) this.#context.putImageData(this.#pixels, 0, 0);
      this.#changed = false;
      requestAnimationFrame(draw);
    };
    draw();
  }

  /** Paints `cell`, unless it was painted since the `count`-th time. */
  paint({ cell, color, count }) {
    if (count < this.#counts[cell]) return;
    this.#counts[cell] = count;
    this.#pixels.data.set([1, 3, 5].map((at) => Number.parseInt(color.slice(at, at + 2), 16)), cell * 4);
    this.#pixels.data[cell * 4 + 3] = 255;
    this.#changed = true;
  }

  /** Listens first and reads the picture then, so that no stroke falls in between. */
  #follow(base, told) {
    const socket = new WebSocket(Object.assign(new URL("live", base), { protocol: "ws:" }));
    socket.onmessage = ({ data }) => this.paint(JSON.parse(data));
    socket.onopen = async () => {
      try {
        this.#read(await (await fetch(new URL("picture", base))).arrayBuffer());
        told();
      } catch {
        socket.close();
      }
    };
    // The node is away: it may be back soon.
    socket.onclose = () => setTimeout(() => this.#follow(base, told), 500);
  }

  #read(whole) {
    const colors = new TextDecoder().decode(new Uint8Array(whole, 0, COLORS * COLOR));
    this.palette = Array.from({ length: COLORS }, (_, at) => colors.slice(at * COLOR, (at + 1) * COLOR));
    const cells = new DataView(whole, COLORS * COLOR);
    this.#counts.fill(0);
    for (let cell = 0; cell < SIDE * SIDE; cell += 1) {
      const held = cells.getUint32(cell * 4, true);
      this.paint({ cell, color: this.palette[held & 0xff], count: held >>> 8 });
    }
  }
}
