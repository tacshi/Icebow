// A window made narrow and wide again, on a real window, for looking at: what the bar and the
// Line say must still be drawn. Run against a host: `bash tests/shots.sh resize`.
import { open, test } from "nsh/test";

test("a window made narrow and wide again", async () => {
  const app = await open("..", { width: 900, height: 700, colorScheme: "dark" });
  await app.waitFor("label:/, choose a computer$/");
  // With a session on the host, so that the narrow window has a list to show.
  await app.type("label:Say what you want", "Look around");
  await app.press("label:Send");
  await app.waitFor("text:/^Nothing was done/");
  await app.press("text:Look around >> nth=1");
  await app.waitFor("text:Say what you want…");
  await app.screenshot("out/resize-1-wide.png");
  // As a hand drags the window's edge: many sizes in a row, across the line where the list
  // moves beside the open session, there and back and there again.
  const drag = async (from: number, to: number) => {
    const step = from < to ? 12 : -12;
    for (let width = from; step > 0 ? width <= to : width >= to; width += step) await app.setViewport(width, 700);
  };
  await drag(900, 660);
  await drag(660, 900);
  await drag(900, 660);
  await app.waitFor("label:/, choose a computer$/");
  await new Promise((soon) => setTimeout(soon, 400));
  await app.screenshot("out/resize-2-narrow.png");
  await drag(660, 900);
  await app.waitFor("label:/, choose a computer$/");
  await new Promise((soon) => setTimeout(soon, 400));
  await app.screenshot("out/resize-3-wide-again.png");
});
