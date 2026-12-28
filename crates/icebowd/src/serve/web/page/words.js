// What the page says, in the first of the browser's languages that Icebow speaks.

const SPOKEN = ["en", "es", "fr", "ja", "ko", "zh-Hans", "zh-Hant"];
let words = {};

function chosen() {
  for (const wanted of navigator.languages) {
    let locale;
    try {
      locale = new Intl.Locale(wanted).maximize();
    } catch {
      // Some give what their system is set to, as "C", which names no language.
      continue;
    }
    const named = locale.language === "zh" ? `zh-${locale.script}` : locale.language;
    if (SPOKEN.includes(named)) return named;
  }
  return "en";
}

export async function load() {
  const language = chosen();
  document.documentElement.lang = language;
  words = await (await fetch(`/words/${language}.json`)).json();
}

export function say(key, holes = {}) {
  return words[key].replace(/\{(\w+)\}/g, (_, hole) => holes[hole]);
}

const UNITS = [["day", 86400], ["hour", 3600], ["minute", 60]];

/** How long ago `ms` was, in a few letters. */
export function ago(ms) {
  const seconds = (Date.now() - ms) / 1000;
  const relative = new Intl.RelativeTimeFormat(document.documentElement.lang, { numeric: "auto", style: "narrow" });
  for (const [unit, length] of UNITS) {
    if (seconds >= length) return relative.format(-Math.floor(seconds / length), unit);
  }
  return relative.format(0, "minute");
}
