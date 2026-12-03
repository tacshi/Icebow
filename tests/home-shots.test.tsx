import { open, test } from "nsh/test";

// The page a new session starts from, on a computer: the Line in its middle, the recent projects
// under it, the one picked shaded.
for (const colorScheme of ["light", "dark"] as const) {
  test(`new session, computer, ${colorScheme}`, async () => {
    const app = await open("..", { width: 1200, height: 760, colorScheme });
    await app.waitFor("label:New session");
    await app.press("label:New session");
    await app.waitFor("text:/^Say what you want$/");
    await app.wait(800);
    await app.screenshot(`out/home-computer-${colorScheme}.png`);
  });
}
