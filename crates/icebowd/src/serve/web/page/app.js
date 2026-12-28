// Icebow in a browser: the sessions of one host, and what is said in them.

import { Conversation } from "./conversation.js";
import { Host } from "./host.js";
import { make, show } from "./make.js";
import { markdown } from "./markdown.js";
import { ago, load, say } from "./words.js";

const NEW = "new";
const REJECTS = ["reject_once", "reject_always"];
const RESTS = 250;

const sessions = new Map();
const conversations = new Map();
const drafts = new Map();
let projects = [];
let settings = null;
/** Whether the host has told what a new session can be begun with: its projects, and its settings. */
const told = { projects: false, settings: false };
let matches = null;
let standing = "connecting";
/** The session shown, `NEW` while one is begun, or null for the list alone on a small screen. */
let open = null;
/** The session whose conversation the host tells. */
let watched = null;
/** The session last begun here, which may be open before the host tells of it. */
let begun = null;

const status = document.getElementById("status");
const app = document.getElementById("app");
const host = new Host(hear, stand);

// What was asked and refused, or could not be asked.
const tell = make("p.tell", { role: "alert", hidden: true });

async function ask(method, params) {
  tell.hidden = true;
  try {
    return await host.ask(method, params);
  } catch (why) {
    tell.textContent = why.message || say("reconnecting");
    tell.hidden = false;
    return null;
  }
}

function hear(frame) {
  switch (frame.frame) {
    case "event":
      hearEvent(frame);
      break;
    case "settings":
      settings = frame;
      break;
    case "item":
    case "saying":
    case "busy":
      conversations.get(frame.session)?.take(frame);
      break;
    case "bye":
      status.textContent = frame.reason;
      status.hidden = false;
      return;
    default:
      return;
  }
  draw();
}

function hearEvent(event) {
  switch (event.kind) {
    case "snapshot":
      sessions.clear();
      for (const session of event.sessions) sessions.set(session.id, session);
      projects = event.projects;
      told.projects = true;
      if (open && open !== NEW && !sessions.has(open)) leave();
      break;
    case "session":
      sessions.set(event.session.id, event.session);
      break;
    case "gone":
      sessions.delete(event.id);
      conversations.delete(event.id);
      if (event.id === open) leave();
      break;
    case "projects":
      projects = event.projects;
      break;
  }
}

function stand(how) {
  standing = how;
  if (how === "connected") {
    watched = null;
    host.ask("shell.subscribe", { cursor: null }).catch(() => {});
    host.ask("host.settings").then((answer) => {
      settings = answer.settings;
    }, () => {}).finally(() => {
      told.settings = true;
      draw();
    });
    watch();
  }
  status.textContent = how === "connecting" ? say("connecting") : say("reconnecting");
  status.hidden = how === "connected" || how === "unpaired";
  draw();
}

/** Hears the conversation of the open session, which its host then goes on telling. */
function watch() {
  if (standing !== "connected") return;
  const wanted = open === NEW ? null : open;
  if (watched === wanted) return;
  if (watched) host.ask("sessions.unwatch", { session: watched }).catch(() => {});
  watched = wanted;
  if (!wanted) return;
  // One heard before goes on from where it was.
  if (!conversations.has(wanted)) conversations.set(wanted, new Conversation());
  const conversation = conversations.get(wanted);
  conversation.interrupted();
  host.ask("sessions.watch", { session: wanted, cursor: conversation.last }).catch(() => {});
}

/** The session that was open is not there anymore: back to the list. */
function leave() {
  history.replaceState(null, "", location.pathname);
  follow();
}

function follow() {
  const before = open;
  open = location.hash.slice(1) || null;
  if (open && ![NEW, begun].includes(open) && told.projects && !sessions.has(open)) {
    leave();
    return;
  }
  tell.hidden = true;
  watch();
  // The list stays as it is, scrolled to where it was.
  app.querySelector("main")?.replaceWith(opened());
  drawNow();
  if (open) app.querySelector("main [autofocus]")?.focus({ preventScroll: true });
  else if (before) listed.querySelector(`[href="#${CSS.escape(before)}"]`)?.focus({ preventScroll: true });
}

let drawing = false;
function draw() {
  if (drawing) return;
  drawing = true;
  requestAnimationFrame(() => {
    drawing = false;
    drawNow();
  });
}

function drawNow() {
  if (standing === "unpaired") {
    app.replaceChildren(unpaired());
    return;
  }
  if (!app.querySelector("nav")) app.replaceChildren(list(), opened());
  app.classList.toggle("alone", !open);
  drawList();
  if (open === NEW) drawNew();
  else if (open) drawSession();
}

function unpaired() {
  const [before, after] = say("how_to_pair", { command: "\n" }).split("\n");
  return make("main.unpaired", {}, make("h1", {}, say("not_paired")), make("p", {}, before, make("code", {}, "icebowd web"), after));
}

// The list

const listed = make("div.listed");
const search = make("input", { type: "search", oninput: searched });
let resting = 0;

function list() {
  search.placeholder = search.ariaLabel = say("search");
  return make(
    "nav",
    { "aria-label": say("sessions") },
    make("header", {}, search, make("a.button.main", { href: `#${NEW}` }, say("new_session"))),
    listed,
  );
}

function searched() {
  clearTimeout(resting);
  matches = null;
  const query = search.value.trim();
  if (query) {
    resting = setTimeout(async () => {
      const found = await host.ask("sessions.search", { query }).catch(() => null);
      if (!found || query !== search.value.trim()) return;
      matches = new Map(found.matches.map((match) => [match.session, match.excerpt]));
      draw();
    }, RESTS);
  }
  draw();
}

function groupOf({ state, settled }) {
  if (state === "waiting") return "needs_you";
  if (state === "running") return "working";
  return settled ? "settled" : "done";
}

function drawList() {
  const all = [...sessions.values()].filter(({ archived, role }) => !archived && !role);
  all.sort((a, b) => b.updated_ms - a.updated_ms);
  const words = search.value.toLowerCase().split(/\s+/).filter(Boolean);
  let groups;
  if (words.length) {
    const named = ({ title, projects: within }) => words.every((word) => `${title}\n${within.join("\n")}`.toLowerCase().includes(word));
    groups = [["found", all.filter((session) => named(session) || matches?.has(session.id))]];
  } else {
    const by = Map.groupBy ? Map.groupBy(all, groupOf) : all.reduce((kept, one) => kept.set(groupOf(one), [...(kept.get(groupOf(one)) ?? []), one]), new Map());
    groups = ["needs_you", "working", "done", "settled"].map((name) => [name, by.get(name) ?? []]);
  }
  const pieces = [];
  for (const [name, within] of groups) {
    if (!within.length && name !== "found") continue;
    pieces.push({ key: name, stamp: within.length, make: () => make("h2", {}, say(name), make("span", {}, String(within.length))) });
    for (const session of within) {
      const excerpt = words.length ? matches?.get(session.id) : null;
      const { id, title, state, says, projects: where, updated_ms: when } = session;
      const about = [where[0], ago(when)].filter(Boolean).join(" · ");
      const stamp = JSON.stringify([title, state, says, about, excerpt, id === open]);
      pieces.push({ key: id, stamp, make: () => row(session, about, excerpt) });
    }
  }
  if (words.length && !groups[0][1].length) pieces.push({ key: "none", stamp: "", make: () => make("p.aside", {}, say("no_match")) });
  show(listed, pieces);
}

function row({ id, title, state, says }, about, excerpt) {
  return make(
    "a.row",
    { href: `#${id}`, "aria-current": id === open ? "page" : null, "data-state": state },
    make("strong", {}, title),
    make("span.says", {}, excerpt ?? says),
    make("small", {}, about),
  );
}

// The session open

const lines = make("div.history");
const earlier = make("button.plain", { type: "button", onclick: showEarlier });
const said = make("div.said-all", {}, earlier, lines);
const asked = make("div.asked");
const head = make("header");
const foot = make("footer");

function opened() {
  if (!open) return make("main.empty");
  if (open === NEW) return make("main.begin", {}, back(), tell);
  return make("main", {}, head, said, asked, tell, foot);
}

function back() {
  return make("a.button.back", { href: "#", "aria-label": say("back") }, "‹");
}

function showEarlier() {
  const conversation = conversations.get(open);
  const from = said.scrollHeight - said.scrollTop;
  conversation.shown += 240;
  drawNow();
  said.scrollTop = said.scrollHeight - from;
}

function drawSession() {
  const session = sessions.get(open);
  const conversation = conversations.get(open);
  if (!session || !conversation) return;
  const going = session.state === "running";
  document.title = `${session.title} · Icebow`;

  // It follows what comes, unless the person scrolled up to read.
  const follows = said.scrollHeight - said.scrollTop - said.clientHeight < 80 || lines.dataset.of !== open;
  if (lines.dataset.of !== open) {
    lines.dataset.of = open;
    lines.replaceChildren();
    lines.shown = new Map();
  }
  const pieces = conversation.pieces(session.asked ?? session.title, going);
  const cut = Math.max(0, pieces.length - conversation.shown);
  earlier.textContent = say("earlier");
  earlier.hidden = !cut;
  show(lines, pieces.slice(cut));

  const { title, state, projects: where, agent, held } = session;
  show(head, [{ key: open, stamp: JSON.stringify([title, state, where, agent, session.settled, !!session.changes]), make: () => heading(session) }]);
  const request = session.request;
  show(asked, [
    ...held.map((one) => ({ key: one.id, stamp: one.text, make: () => heldMessage(one) })),
    ...(request ? [{ key: `request-${request.id}`, stamp: JSON.stringify(request), make: () => card(request) }] : []),
  ]);
  show(foot, [{ key: open, stamp: "", make: () => composer(say("say"), (text) => ask("sessions.send", { text, session: open, once: crypto.randomUUID() })) }]);
  // Last, for what is under the conversation takes room from it.
  if (follows) said.scrollTop = said.scrollHeight;
}

function heading({ title, state, settled, projects: where, agent, changes }) {
  const button = (name, onclick) => make("button", { type: "button", onclick }, say(name));
  const session = open;
  const archive = async () => {
    if ((await ask("sessions.archive", { session, archived: true })) && open === session) location.hash = "";
  };
  return make(
    "div.heading",
    {},
    back(),
    make("div.title", {}, make("h1", {}, title), make("small", {}, [where.join(", "), agent].filter(Boolean).join(" · "))),
    changes && button("changes", showChanges),
    state === "running" && button("stop", () => ask("sessions.stop", { session })),
    state !== "running" && state !== "waiting" && (settled ? button("archive", archive) : button("settle", () => ask("sessions.settle", { session }))),
  );
}

function heldMessage({ text }) {
  return make("p.held", {}, make("small", {}, say("waiting_to_send")), text);
}

/** A field to write in and its button. Return sends, except where a screen is what is typed on. */
function composer(named, send, more = []) {
  const place = open;
  const field = make("textarea", { rows: 1, value: drafts.get(place) ?? "", placeholder: named, "aria-label": named, autofocus: true });
  field.addEventListener("input", () => drafts.set(place, field.value));
  const typed = matchMedia("(pointer: coarse)");
  field.addEventListener("keydown", (event) => {
    if (event.key !== "Enter" || event.shiftKey || typed.matches) return;
    event.preventDefault();
    if (!event.isComposing && event.keyCode !== 229) form.requestSubmit();
  });
  const button = make("button.main", { type: "submit" }, say("send"));
  const form = make(
    "form.composer",
    {
      onsubmit: async (event) => {
        event.preventDefault();
        const text = field.value.trim();
        if (!text || button.disabled) return;
        button.disabled = true;
        const answer = await send(text);
        button.disabled = false;
        if (answer === null) return;
        field.value = "";
        drafts.delete(place);
      },
    },
    ...more,
    field,
    button,
  );
  return form;
}

// What an agent asks

/** The place `url` leads to, when it is a web page. */
function placeOf(url) {
  if (!/^https?:\/\//i.test(url ?? "") || !URL.canParse(url)) return null;
  return new URL(url).host || null;
}

/** What would work, and where, when the request is to begin a session. */
function errandOf({ agent_name: agent, model_name: model, effort_name: effort, computer, folders = [], pause_reason: why }) {
  const facts = [agent, model, effort, computer, folders.join(", ")].filter(Boolean).join(" · ");
  return [facts && make("p.aside", {}, facts), why && make("p.aside", {}, why)];
}

function card(request) {
  const { id, title, what, plan, errand, details = [], questions = [], choices, url } = request;
  const place = placeOf(url);
  const fields = questions.map(question);
  const answer = (choice) => ask("requests.answer", { session: open, request: id, choice });
  const buttons = questions.length
    ? [
        make("button.main", { type: "submit" }, say("answer")),
        ...choices.filter(({ kind }) => REJECTS.includes(kind)).slice(0, 1)
          .map((choice) => make("button", { type: "button", onclick: () => answer(choice.id) }, say("skip"))),
      ]
    : choices.map(({ id: choice, name }, nth) =>
        make(nth ? "button" : "button.main", { type: "button", onclick: () => answer(choice) }, name));
  return make(
    "form.card.request",
    {
      onsubmit: (event) => {
        event.preventDefault();
        const answers = fields.map(({ read }) => read());
        ask("requests.reply", { session: open, request: id, answers });
      },
    },
    make("h2", {}, title),
    what && make("pre", { tabIndex: 0 }, what),
    ...(errand ? errandOf(errand) : []),
    ...details.map(({ label, text }) => make("details", {}, make("summary", {}, label), make("pre", { tabIndex: 0 }, text))),
    plan && markdown(plan),
    place && make("a", { href: url, target: "_blank", rel: "noopener noreferrer" }, say("open_page", { place })),
    ...fields.map(({ element }) => element),
    make("div.buttons", {}, ...buttons),
  );
}

function question({ id, text, options = [], many = false, own = false, required = false }) {
  const picks = options.map(({ value, name, about }) => {
    const box = make("input", { type: many ? "checkbox" : "radio", name: id, value, required: required && !many && !own });
    return { box, element: make("label", {}, box, make("span", {}, name, about && make("small", {}, about))) };
  });
  const writes = own || !options.length;
  const written = writes && make("input", { type: "text", "aria-label": say("your_answer"), placeholder: say("your_answer"), required: required && !options.length });
  return {
    element: make("fieldset", {}, make("legend", {}, text), ...picks.map(({ element }) => element), written),
    read: () => ({
      question: id,
      picked: picks.filter(({ box }) => box.checked).map(({ box }) => box.value),
      written: written ? written.value.trim() : "",
    }),
  };
}

// A new session

function choose(name, choices, onchange) {
  const field = make("select", { onchange }, ...choices.map(([value, shown]) => make("option", { value }, shown)));
  return { field, element: make("label.choose", {}, make("span", {}, say(name)), field) };
}

function drawNew() {
  const place = app.querySelector(".begin");
  if (!told.projects || !told.settings || place.querySelector(".new")) return;
  tell.before(begin());
  if (!matchMedia("(pointer: coarse)").matches) place.querySelector("textarea").focus({ preventScroll: true });
}

function begin() {
  document.title = `${say("new_session")} · Icebow`;
  const project = choose("project", [...projects.map(({ id, name }) => [id, name]), ["", say("no_project")]], places);
  const where = choose("where", [["new", say("on_new_branch")], ["here", say("in_folder")]]);
  const able = (settings?.agents ?? []).filter(({ found, disabled, signed_in: signed }) => found && !disabled && signed !== false);
  // The one that takes sessions here is offered first, even when it is not one of those Icebow knows.
  const taking = able.find(({ id, name }) => [id, name].includes(settings?.taking));
  const agents = able.map(({ id, name }) => [id, name]);
  const agent = choose("agent", taking || !settings?.taking ? agents : [["", settings.taking], ...agents]);
  if (taking) agent.field.value = taking.id;
  function places() {
    where.element.hidden = !projects.find(({ id }) => id === project.field.value)?.repository;
  }
  places();
  const send = async (text) => {
    const branching = where.element.hidden ? undefined : where.field.value === "new" ? { kind: "new", from: "trunk" } : { kind: "here" };
    const answer = await ask("sessions.send", {
      text,
      projects: project.field.value ? [project.field.value] : [],
      agent: agent.field.value || undefined,
      branching,
      once: crypto.randomUUID(),
    });
    if (answer?.session) location.hash = begun = answer.session;
    return answer;
  };
  const picks = make("div.picks", {}, project.element, where.element, agent.field.length > 0 && agent.element);
  return make("div.new", {}, make("h1", {}, say("new_session")), composer(say("say"), send, [picks]));
}

// What a session changed

function diffLines(text) {
  return text.split("\n").map((line) => {
    const kind = line.startsWith("@@") ? "at" : line.startsWith("+") ? "added" : line.startsWith("-") ? "removed" : "";
    return make(kind ? `span.${kind}` : "span", {}, `${line}\n`);
  });
}

/** The parts of a patch, a file each: its path, and its lines from the first that changed. */
function patchedFiles(text) {
  return text.split(/^(?=diff --git )/m).filter((part) => part.startsWith("diff --git ")).map((part) => {
    const path = /^\+\+\+ b\/(.*)$/m.exec(part)?.[1] ?? /^--- a\/(.*)$/m.exec(part)?.[1] ?? /^diff --git a\/.* b\/(.*)$/m.exec(part)?.[1] ?? "";
    const from = part.search(/^@@/m);
    return { path, lines: from < 0 ? "" : part.slice(from).trimEnd() };
  });
}

async function showChanges() {
  const answer = await ask("changes.patch", { session: open, all_turns: true });
  if (!answer) return;
  const patched = answer.patched.projects.filter(({ text, cut }) => text || cut);
  const shown = patched.map(({ name, text, cut }) => [
    patched.length > 1 && make("h3", {}, name),
    ...patchedFiles(text).map(({ path, lines }) =>
      make("details.file", { open: true }, make("summary", {}, path), lines && make("pre.diff", { tabIndex: 0 }, ...diffLines(lines)))),
    cut && make("p.aside", {}, say("too_big")),
  ]);
  const dialog = make(
    "dialog.changes",
    { closedby: "any", "aria-label": say("changes"), onclose: () => dialog.remove() },
    make("header", {}, make("h2", {}, say("changes")), make("button", { type: "button", onclick: () => dialog.close() }, say("close"))),
    ...(patched.length ? shown.flat() : [make("p.aside", {}, say("no_changes"))]),
  );
  document.body.append(dialog);
  dialog.showModal();
}

await load();
open = /^#(new|w[\w-]*)$/.test(location.hash) ? location.hash.slice(1) : null;
host.connect();
addEventListener("hashchange", follow);
