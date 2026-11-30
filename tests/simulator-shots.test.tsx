import { open, test } from "nsh/test";

const schemes = ["light", "dark"] as const;

for (const colorScheme of schemes) {
  test(`the simulator, ${colorScheme}`, async () => {
    const app = await open("..", { width: 1100, height: 760, colorScheme });
    await app.waitFor("id:simulator-button", { timeout: 20000 });
    await app.screenshot(`out/simulator-${colorScheme}-button.png`);
    await app.press("id:simulator-button");
    await app.waitFor("id:simulator");
    await app.waitUntil(() => !app.texts().some((text) => text.includes("Asking for a picture")), { timeout: 20000 });
    await app.wait(800);
    await app.screenshot(`out/simulator-${colorScheme}-float.png`);
    await app.drag("id:simulator-screen", { x: 2, y: 1 });
    await app.wait(1500);
    await app.screenshot(`out/simulator-${colorScheme}-tapped.png`);
    await app.drag("id:simulator-screen", { x: 0, y: -160 });
    await app.wait(1500);
    await app.screenshot(`out/simulator-${colorScheme}-swiped.png`);
    await app.press("id:terminal-button");
    await app.waitFor("id:terminal");
    await app.wait(1500);
    await app.screenshot(`out/simulator-${colorScheme}-beside-terminal.png`);
    await app.press("label:Hide the terminal");
    await app.press("label:Fill the window");
    await app.wait(1200);
    await app.screenshot(`out/simulator-${colorScheme}-full.png`);
    await app.press("label:Back to a window");
    await app.press("label:Hide the simulator");
    await app.wait(800);
    await app.screenshot(`out/simulator-${colorScheme}-closed.png`);
  });

  test(`the simulator on a phone, ${colorScheme}`, async () => {
    const app = await open("..", { width: 390, height: 760, colorScheme });
    await app.waitFor("id:simulator-button", { timeout: 20000 });
    await app.press("id:simulator-button");
    await app.waitFor("id:simulator");
    await app.waitUntil(() => !app.texts().some((text) => text.includes("Asking for a picture")), { timeout: 20000 });
    await app.wait(800);
    await app.screenshot(`out/simulator-${colorScheme}-phone-small.png`);
    await app.press("label:Show the simulator larger");
    await app.wait(1200);
    await app.screenshot(`out/simulator-${colorScheme}-phone-full.png`);
  });
}
