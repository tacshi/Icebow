import { open, test } from "nsh/test";

const line = "label:Say what you want";

async function sendMain(app: Awaited<ReturnType<typeof open>>, text: string) {
  await app.type(line, text);
  await app.press("label:Send");
  await app.waitFor(`text:/${text.slice(0, 24)}/`);
}

for (const colorScheme of ["dark", "light"] as const) {
  test(`session beside wide, ${colorScheme}`, async () => {
    const app = await open("..", { width: 1280, height: 760, colorScheme });
    await app.waitFor("label:New session", { timeout: 20000 });

    // Start first session (w1) if not already created in this temp host
    if (app.texts().includes("Nothing here yet")) {
      await sendMain(app, "Build and sign the macOS release DMG on Mac Studio");
      await app.wait(400);
      await app.press("label:New session");
      await app.waitFor("text:/Say what you want/");
      await sendMain(app, "Track the release checklist and watch w1 finish signing");
      await app.wait(600);
    } else {
      await app.press("id:session-w2");
      await app.waitFor("text:/Track the release checklist/");
    }

    // Click the inline w1 mention chip inside w2's feed to open w1 beside in Right Stage
    await app.press("id:feed >> text:/Build and sign/ >> nth=0");
    await app.waitFor("id:stage-session-body", { timeout: 10000 });
    await app.wait(500);

    // Send a quick follow-up directly via the Right Stage compact reply bar
    if (colorScheme === "dark") {
      await app.type("id:stage-session-input", "Use the Developer ID cert from Keychain");
      await app.press("id:stage-session-send");
      await app.waitFor("id:stage-session-body >> text:/Developer ID cert/", { timeout: 10000 });
      // Main pane must stay on w2 (not hijacked by w1)
      await app.waitFor("id:feed >> text:/Track the release checklist/", { timeout: 5000 });
      await app.wait(500);
    }

    await app.screenshot(`out/beside-wide-${colorScheme}.png`);

    if (colorScheme === "dark") {
      // Swap left <-> right via ‹ Main
      await app.press("id:stage-session-swap");
      await app.waitFor("id:feed >> text:/Developer ID cert/", { timeout: 5000 });
      await app.waitFor("id:stage-session-body >> text:/Track the release checklist/", { timeout: 5000 });
      await app.wait(500);
      await app.screenshot("out/beside-swapped-dark.png");
      // Swap back so light test sees w2 on main
      await app.press("id:stage-session-swap");
      await app.waitFor("id:feed >> text:/Track the release checklist/", { timeout: 5000 });
      await app.wait(400);
    }
  });
}

test("session beside medium auto-parks inbox, dark", async () => {
  const app = await open("..", { width: 960, height: 720, colorScheme: "dark" });
  await app.waitFor("label:New session", { timeout: 20000 });
  await app.press("id:session-w2");
  await app.waitFor("text:/Track the release checklist/");
  await app.press("id:feed >> text:/Build and sign/ >> nth=0");
  await app.waitFor("id:stage-session-body", { timeout: 10000 });
  await app.wait(600);
  await app.screenshot("out/beside-medium-dark.png");
});
