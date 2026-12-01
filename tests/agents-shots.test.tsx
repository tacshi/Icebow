import { open, test } from "nsh/test";

const sizes = [
  { name: "computer", width: 900, height: 760 },
  { name: "phone", width: 390, height: 760 },
];
const schemes = ["light", "dark"] as const;

for (const size of sizes) {
  for (const colorScheme of schemes) {
    const name = `${size.name}-${colorScheme}`;

    // Settings opens from the narrow layout's bar, then the window takes its size.
    test(`agents, ${size.name}, ${colorScheme}`, async () => {
      const app = await open("..", { width: 390, height: size.height, colorScheme });
      await app.waitFor("label:New session");
      await app.press("label:Settings");
      await app.press("text:/^Agents$/ >> nth=0");
      await app.setViewport(size.width, size.height);
      await app.waitFor("text:/^Sign-ins checked /");
      await app.wait(6000);
      await app.screenshot(`out/agents-${name}.png`);
      await app.press("label:/^Antigravity, / >> nth=0");
      await app.wait(500);
      await app.screenshot(`out/agents-${name}-another.png`);
    });
  }
}

test("agents, signing in, computer, light", async () => {
  const app = await open("..", { width: 390, height: 760, colorScheme: "light" });
  await app.waitFor("label:New session");
  await app.press("label:Settings");
  await app.press("text:/^Agents$/ >> nth=0");
  await app.setViewport(900, 760);
  await app.waitFor("text:/^Sign-ins checked /");
  await app.press("label:/^Antigravity, / >> nth=0");
  await app.waitFor("text:/^Log in from the terminal$/");
  await app.press("text:/^Log in from the terminal$/");
  await app.wait(5000);
  await app.screenshot("out/agents-signing-in.png");
});
