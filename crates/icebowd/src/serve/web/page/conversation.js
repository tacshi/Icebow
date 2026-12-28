// A session's conversation: what its host tells of it, and how that is shown.

import { make } from "./make.js";
import { markdown } from "./markdown.js";
import { say } from "./words.js";

/** How many pieces are shown until the person asks for earlier ones. */
const SHOWN = 120;

/** What was said and done in one session, as its host tells it. */
export class Conversation {
  #items = [];
  /** What the agent is saying now, and what it is busy with. */
  saying = "";
  busy = "";
  shown = SHOWN;

  /** The last its host told of it, to go on from: none when it told nothing yet. */
  get last() {
    return this.#items.at(-1)?.seq ?? null;
  }

  /** What was being said when its host stopped telling is told again, when it still is. */
  interrupted() {
    this.saying = "";
    this.busy = "";
  }

  /** Takes `frame`, one its host tells of this session. */
  take(frame) {
    if (frame.frame === "saying") {
      this.saying = frame.text;
    } else if (frame.frame === "busy") {
      this.busy = frame.text ?? "";
    } else {
      if (frame.item === "rewound") this.#items = this.#items.filter(({ seq }) => seq < frame.to);
      else if (!this.#items.some(({ seq }) => seq === frame.seq)) this.#items.push(frame);
      if (frame.item === "message") this.saying = "";
    }
  }

  /**
   * What is shown, from the first to the last: `{ key, stamp, make }` each, as `show` takes them.
   * `first` is what the session was asked first, which its items do not tell.
   */
  pieces(first, going) {
    const pieces = [{ key: "first", stamp: first, make: () => SHOWS.said({ text: first }) }];
    const steps = new Map();
    let group = null;
    let todos = null;
    for (const item of this.#items) {
      if (item.item === "step" && !item.moment) {
        const id = item.detail?.id;
        const before = id && steps.get(id);
        if (before) {
          before.group.steps[before.at] = item;
          before.group.stamp = `${before.group.steps.length}-${item.seq}`;
          continue;
        }
        if (!group) {
          group = { key: `steps-${item.seq}`, steps: [], stamp: "" };
          const { key } = group;
          const own = group;
          pieces.push({ key, get stamp() { return own.stamp; }, make: (old) => stepped(own.steps, old) });
        }
        if (id) steps.set(id, { group, at: group.steps.length });
        group.steps.push(item);
        group.stamp = `${group.steps.length}-${item.seq}`;
        continue;
      }
      if (item.item === "plan") {
        // Only as it stands now.
        if (todos !== null) pieces.splice(todos, 1);
        todos = pieces.length;
      }
      const shown = SHOWS[item.item];
      if (!shown) continue;
      group = null;
      pieces.push({ key: item.seq, stamp: item.seq, make: () => shown(item) });
    }
    if (this.saying) pieces.push({ key: "saying", stamp: this.saying, make: () => markdown(this.saying) });
    if (going) {
      const doing = this.busy || say("working");
      pieces.push({ key: "busy", stamp: doing, make: () => make("p.busy", {}, doing) });
    }
    return pieces;
  }
}

function quote({ words, reply } = {}) {
  return [make("blockquote", {}, words), reply && make("p", {}, reply)];
}

function quotes(about) {
  if (!about) return [];
  return (Array.isArray(about) ? about : [about]).flatMap((one) => quote(typeof one === "string" ? { words: one } : one));
}

function elsewhere(title) {
  return make("p.aside", {}, title && make("strong", {}, title), title && " ", say("open_in_icebow"));
}

const SHOWS = {
  said: ({ text, about, from, files = [] }) =>
    make(
      "article.said",
      { "aria-label": from ?? say("you_said") },
      from && make("small", {}, from),
      ...quotes(about),
      make("p", {}, text),
      files.length > 0 && make("small", {}, files.map(({ name }) => name).join(", ")),
    ),
  message: ({ text }) => markdown(text),
  step: ({ text }) => make("p.aside", {}, text),
  note: ({ text }) => make("p.aside", {}, text),
  proposal: ({ text }) => make("section.card", {}, make("h3", {}, say("plan")), markdown(text)),
  plan: ({ items }) =>
    make(
      "section.card",
      {},
      make("h3", {}, say("todos")),
      make("ul.todos", {}, ...items.map(({ text, state, ended }) => make("li", { "data-state": ended ?? state }, text))),
    ),
  visual: ({ title, svg }) =>
    make("figure", {}, make("img", { src: `data:image/svg+xml,${encodeURIComponent(svg)}`, alt: title }), make("figcaption", {}, title)),
  picture: ({ file }) => elsewhere(file.name),
  canvas: ({ title }) => elsewhere(title),
  plugin_card: ({ title }) => elsewhere(title),
  spawned: ({ child, here, asked }) =>
    make("p.aside", {}, here ? make("a", { href: `#${child}` }, asked || child) : asked || child),
};

function step({ text, detail }) {
  const { status = "done", command, output, exit_code: code } = detail ?? {};
  const more = [command && `$ ${command}`, output, code ? `(${code})` : ""].filter(Boolean).join("\n");
  if (!more) return make("p.step", { "data-state": status }, text);
  return make("details.step", { "data-state": status }, make("summary", {}, text), make("pre", { tabIndex: 0 }, more));
}

function stepped(steps, before) {
  if (steps.length === 1) return step(steps[0]);
  const count = say("steps", { count: steps.length });
  const latest = steps.at(-1).text;
  const open = before?.matches("details.steps[open]");
  return make(
    "details.steps",
    { open },
    make("summary", {}, make("span", {}, count), make("span.latest", {}, latest)),
    ...steps.map(step),
  );
}
