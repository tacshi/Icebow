// Makes elements. Text goes in as text only, never as markup: what agents write is not trusted.

/** An element named `tag` ("button.plain" gives it a class), with `props` and `children`. */
export function make(tag, props = {}, ...children) {
  const [name, ...classes] = tag.split(".");
  const made = document.createElement(name);
  made.classList.add(...classes);
  for (const [key, value] of Object.entries(props)) {
    if (value === undefined || value === null || value === false) continue;
    if (key.startsWith("on")) made.addEventListener(key.slice(2), value);
    else if (key in made && !key.startsWith("aria") && key !== "list" && key !== "role") made[key] = value;
    else made.setAttribute(key, value === true ? "" : value);
  }
  made.append(...children.flat().filter((child) => child !== null && child !== undefined && child !== false));
  return made;
}

/**
 * Shows `wanted` in `parent`, in order: a list of `{ key, stamp, make }`. An element whose key and
 * stamp are as they were stays as it is, so what is selected, open or typed in it stays too.
 */
export function show(parent, wanted) {
  const shown = (parent.shown ??= new Map());
  const next = new Map();
  let at = parent.firstElementChild;
  for (const { key, stamp, make: build } of wanted) {
    const before = shown.get(key);
    const kept = before?.stamp === stamp ? before.element : build(before?.element);
    if (before && before.element !== kept) {
      if (at === before.element) at = at.nextElementSibling;
      before.element.remove();
    }
    if (kept === at) at = at.nextElementSibling;
    else parent.insertBefore(kept, at);
    next.set(key, { stamp, element: kept });
  }
  for (const [key, { element }] of shown) if (!next.has(key)) element.remove();
  parent.shown = next;
}
