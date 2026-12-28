// Shows Markdown as elements. No markup in it is taken as markup, and only web links are links.

import { make } from "./make.js";

const INLINE =
  /(`+)([\s\S]*?[^`])\1(?!`)|\*\*([\s\S]+?)\*\*|(?<![\w*])[*_](?=\S)([^*_\n]+?)(?<=\S)[*_](?![\w*])|~~([\s\S]+?)~~|!?\[([^\]\n]*)\]\(<?([^)\s>]+)>?(?:\s+"[^"]*")?\)|(https?:\/\/[^\s<>()"'`]*[^\s<>()"'`.,;:!?])/g;

function link(text, address) {
  if (!/^https?:\/\//i.test(address)) return make("code", { title: address }, text);
  return make("a", { href: address, target: "_blank", rel: "noopener noreferrer" }, text);
}

function inline(text) {
  const shown = [];
  let from = 0;
  for (const found of text.matchAll(INLINE)) {
    if (found.index > from) shown.push(text.slice(from, found.index));
    const [whole, , code, bold, leaning, struck, name, address, bare] = found;
    if (code !== undefined) shown.push(make("code", {}, code.trim() || code));
    else if (bold !== undefined) shown.push(make("strong", {}, ...inline(bold)));
    else if (leaning !== undefined) shown.push(make("em", {}, ...inline(leaning)));
    else if (struck !== undefined) shown.push(make("s", {}, ...inline(struck)));
    else if (bare !== undefined) shown.push(link(bare, bare));
    else shown.push(link(name || address, address));
    from = found.index + whole.length;
  }
  if (from < text.length) shown.push(text.slice(from));
  return shown;
}

const FENCE = /^(\s*)(`{3,}|~{3,})\s*([^\s`]*)/;
const LISTED = /^(\s*)([-*+]|\d{1,9}[.)])\s+(.*)$/;
const RULE = /^\s{0,3}([-*_])(\s*\1){2,}\s*$/;
const HEADING = /^\s{0,3}(#{1,6})\s+(.*?)(?:\s+#+)?\s*$/;
const TABLE_RULE = /^\s*\|?\s*:?-+:?\s*(\|\s*:?-+:?\s*)*\|?\s*$/;

function cells(line) {
  const inner = line.trim().replace(/^\|/, "").replace(/(?<!\\)\|$/, "");
  return inner.split(/(?<!\\)\|/).map((cell) => cell.trim().replaceAll("\\|", "|"));
}

function table(lines) {
  const row = (line, tag) => make("tr", {}, ...cells(line).map((cell) => make(tag, {}, ...inline(cell))));
  const body = make("tbody", {}, ...lines.slice(2).map((line) => row(line, "td")));
  // Wider than the page, it scrolls by itself, by keyboard too.
  return make("div.wide", { tabIndex: 0 }, make("table", {}, make("thead", {}, row(lines[0], "th")), body));
}

function list(lines) {
  const [, margin, mark] = LISTED.exec(lines[0]);
  const items = [];
  for (const line of lines) {
    const found = LISTED.exec(line);
    if (found && found[1].length <= margin.length + 1) items.push([found[3]]);
    else items.at(-1).push(line.replace(new RegExp(`^\\s{0,${margin.length + 4}}`), ""));
  }
  const ordered = /\d/.test(mark);
  const shown = items.map((item) => {
    const task = /^\[([ xX])\]\s+(.*)$/.exec(item[0]);
    if (task) item[0] = task[2];
    const inside = blocks(item);
    // A lone paragraph is the item's own text.
    const content = inside[0]?.tagName === "P" ? [...inside[0].childNodes, ...inside.slice(1)] : inside;
    const box = task && make("input", { type: "checkbox", checked: task[1] !== " ", disabled: true });
    return make("li", {}, box, ...content);
  });
  return make(ordered ? "ol" : "ul", ordered ? { start: parseInt(mark, 10) } : {}, ...shown);
}

function blocks(lines) {
  const shown = [];
  let at = 0;
  const take = (whole) => {
    const from = at;
    while (at < lines.length && whole(lines[at], at - from)) at += 1;
    return lines.slice(from, at);
  };
  const starts = (line) => FENCE.test(line) || HEADING.test(line) || RULE.test(line) || LISTED.test(line) || /^\s*>/.test(line);
  while (at < lines.length) {
    const line = lines[at];
    const fence = FENCE.exec(line);
    const heading = HEADING.exec(line);
    if (!line.trim()) {
      at += 1;
    } else if (fence) {
      at += 1;
      const code = take((inner) => !(inner.trim().startsWith(fence[2]) && !inner.trim().slice(fence[2].length).trim()));
      at += 1;
      shown.push(make("pre", { tabIndex: 0 }, make("code", {}, code.join("\n"))));
    } else if (heading) {
      at += 1;
      // The page's own headings come first.
      shown.push(make(`h${Math.min(6, heading[1].length + 2)}`, {}, ...inline(heading[2])));
    } else if (RULE.test(line)) {
      at += 1;
      shown.push(make("hr"));
    } else if (/^\s*>/.test(line)) {
      const quoted = take((inner) => /^\s*>/.test(inner)).map((inner) => inner.replace(/^\s*> ?/, ""));
      shown.push(make("blockquote", {}, ...blocks(quoted)));
    } else if (LISTED.test(line)) {
      shown.push(list(take((inner, nth) => nth === 0 || LISTED.test(inner) || /^\s{2,}\S/.test(inner) || (!inner.trim() && /^\s+\S|^\s*([-*+]|\d+[.)])\s/.test(lines[at + 1] ?? "")))));
    } else if (line.includes("|") && TABLE_RULE.test(lines[at + 1] ?? "") && cells(line).length === cells(lines[at + 1]).length) {
      shown.push(table(take((inner) => inner.includes("|"))));
    } else {
      const said = take((inner, nth) => inner.trim() && (nth === 0 || !starts(inner)));
      shown.push(make("p", {}, ...inline(said.join("\n"))));
    }
  }
  return shown;
}

export function markdown(text) {
  return make("div.words", {}, ...blocks(text.replaceAll("\r\n", "\n").split("\n")));
}
