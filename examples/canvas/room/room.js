// The room: how the painting goes, and the buttons that break the nodes.

const find = (id) => document.getElementById(id);
const number = new Intl.NumberFormat("en");
const CROWDS = [0, 8, 32, 128];
const STATES = { honest: "Running", lying: "Lying", returning: "Catching up", stopped: "Stopped" };
const DONE = { honest: "is back", lying: "lies", returning: "restored", stopped: "stopped" };
/** How long the chart looks back, in milliseconds. */
const SPAN = 60_000;

/** Asks for something to be done, and says so if it is not. */
async function ask(path) {
  find("said").textContent = "";
  const answer = await fetch(path, { method: "POST" });
  if (!answer.ok) find("said").textContent = await answer.text();
}

function button(text, path) {
  const made = document.createElement("button");
  made.textContent = text;
  made.onclick = async () => {
    made.disabled = true;
    await ask(path).finally(() => (made.disabled = false));
  };
  return made;
}

/** The card of a member: its picture is what this node tells, and no other. */
function card({ id, app }, Picture) {
  const card = document.createElement("div");
  card.className = "card node";
  const canvas = document.createElement("canvas");
  canvas.ariaLabel = `The picture as node ${id} tells it`;
  const [name, state, buttons] = ["h2", "div", "div"].map((kind) => document.createElement(kind));
  name.textContent = `Node ${id}`;
  state.innerHTML = '<span class="state"></span><div class="note"></div>';
  buttons.className = "buttons";
  const [stop, lie, back] = [
    button("Stop", `nodes/${id}/stop`),
    button("Lie", `nodes/${id}/bribe`),
    button("Restore", `nodes/${id}/restore`),
  ];
  buttons.append(stop, lie, back);
  card.append(canvas, name, state, buttons);
  find("nodes").append(card);
  new Picture(canvas, app);
  return ({ conduct, lies }, liar) => {
    card.dataset.conduct = conduct;
    state.querySelector(".state").textContent = STATES[conduct];
    state.querySelector(".note").textContent = lies === 0 ? "" : `${number.format(lies)} lies`;
    stop.hidden = conduct === "stopped";
    lie.hidden = conduct !== "honest";
    lie.disabled = liar;
    back.hidden = conduct === "honest" || conduct === "returning";
  };
}

/** The rate over the last minute, and what was done to the nodes meanwhile. */
class Chart {
  #points = [];
  #events = [];
  #svg = document.querySelector("svg");
  #hovered;

  constructor() {
    this.#svg.onpointermove = (event) => {
      const box = this.#svg.getBoundingClientRect();
      this.#hovered = (event.clientX - box.left) / box.width;
      this.#draw();
    };
    this.#svg.onpointerleave = () => {
      this.#hovered = undefined;
      this.#draw();
    };
  }

  mark(text) {
    this.#events.push({ at: performance.now(), text });
  }

  add(rate) {
    const now = performance.now();
    this.#points.push({ at: now, rate });
    this.#points = this.#points.filter(({ at }) => at > now - SPAN);
    this.#events = this.#events.filter(({ at }) => at > now - SPAN);
    this.#draw();
  }

  #draw() {
    const [left, right, top, bottom] = [34, 530, 30, 112];
    const now = this.#points.at(-1)?.at ?? 0;
    const most = Math.max(100, ...this.#points.map(({ rate }) => rate));
    const step = [50, 100, 200, 250, 500, 1000, 2000, 5000].find((size) => most / size <= 2.5) ?? 10_000;
    const highest = Math.ceil(most / step) * step;
    const x = (at) => right - ((now - at) / SPAN) * (right - left);
    const y = (rate) => bottom - (rate / highest) * (bottom - top);
    const parts = [];
    for (let rate = 0; rate <= highest; rate += step) {
      parts.push(`<line x1="${left}" x2="${right}" y1="${y(rate)}" y2="${y(rate)}" stroke="#2c2c2a"/>`);
      parts.push(`<text x="${left - 6}" y="${y(rate) + 4}" text-anchor="end">${number.format(rate)}</text>`);
    }
    // Labels that would touch take turns between two rows.
    const ends = [-Infinity, -Infinity];
    for (const { at, text } of this.#events) {
      const place = x(at);
      const width = text.length * 6;
      const start = place + 4 + width > right ? place - 4 - width : place + 4;
      const row = ends.findIndex((end) => end < start - 4);
      parts.push(`<line x1="${place}" x2="${place}" y1="${row === 1 ? 14 : 2}" y2="${bottom}" stroke="#898781" stroke-dasharray="2 3"/>`);
      if (row < 0) continue;
      ends[row] = start + width;
      parts.push(`<text class="event" x="${start}" y="${row === 0 ? 10 : 23}">${text}</text>`);
    }
    const line = this.#points.map(({ at, rate }) => `${x(at).toFixed(1)},${y(rate).toFixed(1)}`).join(" ");
    parts.push(`<polyline points="${line}" fill="none" stroke="var(--series)" stroke-width="2" stroke-linejoin="round"/>`);
    const tip = find("tip");
    const pointed = now - (1 - ((this.#hovered ?? 0) * 530 - left) / (right - left)) * SPAN;
    const near = this.#points.find(({ at }) => at >= pointed) ?? this.#points.at(-1);
    tip.hidden = this.#hovered === undefined || near === undefined;
    if (!tip.hidden) {
      parts.push(`<circle cx="${x(near.at)}" cy="${y(near.rate)}" r="4" fill="var(--series)" stroke="var(--card)" stroke-width="2"/>`);
      tip.style.left = `${14 + (x(near.at) / 530) * this.#svg.clientWidth}px`;
      tip.textContent = `${number.format(near.rate)} / s, ${Math.round((now - near.at) / 1_000)} s ago`;
    }
    this.#svg.innerHTML = parts.join("");
  }
}

const chart = new Chart();
const crowds = CROWDS.map((size) => [size, button(String(size), `crowd/${size}`)]);
find("crowd").append(...crowds.map(([, made]) => made));

let cards;
let conducts;
async function show(told) {
  if (cards === undefined) {
    cards = [];
    document.querySelector("iframe").src = told.shown.app;
    // The app serves the script that draws its picture.
    const { Picture } = await import(new URL("picture.js", told.shown.app).href);
    cards = told.members.map((member) => card(member, Picture));
  }
  find("rate").textContent = number.format(told.rate);
  for (const [id, took] of [["median", told.median], ["slowest", told.slowest]]) {
    find(id).innerHTML = `${took.toFixed(took < 10 ? 1 : 0)}<small> ms</small>`;
  }
  const failed = told.unanswered === 0 ? "" : `<small> ${number.format(told.unanswered)} unknown</small>`;
  find("confirmed").innerHTML = number.format(told.confirmed) + failed;
  for (const [id, wrong] of [["lost", told.lost], ["shown", told.shown.lies]]) {
    find(id).textContent = number.format(wrong);
    find(id).parentElement.classList.toggle("bad", wrong > 0);
  }
  for (const [size, made] of crowds) made.ariaPressed = String(size === told.painters);
  for (const [at, member] of told.members.entries()) {
    cards[at]?.(member, told.members.some(({ conduct }) => conduct === "lying"));
    if (conducts !== undefined && conducts[at] !== member.conduct) chart.mark(`Node ${member.id} ${DONE[member.conduct]}`);
  }
  conducts = told.members.map(({ conduct }) => conduct);
  chart.add(told.rate);
}
new EventSource("events").onmessage = ({ data }) => void show(JSON.parse(data));
