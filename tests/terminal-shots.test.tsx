import { open, test } from "nsh/test";

const schemes = ["light", "dark"] as const;

for (const colorScheme of schemes) {
  test(`the terminal, ${colorScheme}`, async () => {
    const app = await open("..", { width: 1100, height: 760, colorScheme });
    await app.waitFor("label:New session", { timeout: 20000 });
    await app.screenshot(`out/terminal-${colorScheme}-button.png`);
    await app.press("id:terminal-button");
    await app.waitFor("id:terminal");
    await app.waitUntil(() => !app.texts().some((text) => text.includes("Starting a shell")), { timeout: 20000 });
    await app.wait(1500);
    await app.waitUntil(() => app.texts().some((text) => /^PS |[$%#] ?$/.test(text)), { timeout: 20000 });
    await app.screenshot(`out/terminal-${colorScheme}-float.png`);
    await app.press("label:Split right");
    await app.waitUntil(() => !app.texts().some((text) => text.includes("Starting a shell")), { timeout: 20000 });
    await app.wait(1500);
    await app.screenshot(`out/terminal-${colorScheme}-split.png`);
    await app.drag("id:terminal-resize", { x: -160, y: -120 });
    await app.wait(800);
    await app.screenshot(`out/terminal-${colorScheme}-resized.png`);
    await app.press("label:Fill the window");
    await app.press("label:Split down");
    await app.wait(2500);
    await app.screenshot(`out/terminal-${colorScheme}-full.png`);
    await app.press("label:New shell");
    await app.wait(2000);
    await app.screenshot(`out/terminal-${colorScheme}-tabs.png`);
    await app.press("label:Hide the terminal");
    await app.waitFor("id:terminal-button");
    await app.screenshot(`out/terminal-${colorScheme}-closed.png`);
  });
}
