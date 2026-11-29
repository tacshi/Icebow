// The home screen on a real window, for looking at: `make shots` runs this on macOS, first with
// no host, then against a daemon it starts, then against a daemon with a real agent and a
// project, and writes out/sessions-*.png.
import { expect, open, test } from "nsh/test";

const sizes = [
  { name: "computer", width: 900, height: 700 },
  { name: "phone", width: 390, height: 700 },
];
const schemes = ["light", "dark"] as const;
const line = "label:Say what you want";

type App = Awaited<ReturnType<typeof open>>;

// A real agent thinks before it answers: longer than one wait allows.
async function eventually(app: App, selector: string) {
  for (let tries = 0; ; tries++) {
    try {
      return await app.waitFor(selector);
    } catch (error) {
      if (tries >= 40) throw error;
    }
  }
}

// The open session's turn has ended: it started (there was a Stop) and nothing is left to stop.
async function settled(app: App) {
  await eventually(app, "text:Stop");
  for (let tries = 0; app.texts().includes("Stop"); tries++) {
    if (tries >= 600) throw new Error("the session never ended");
    await new Promise((soon) => setTimeout(soon, 300));
  }
}

for (const size of sizes) {
  for (const colorScheme of schemes) {
    const name = `${size.name}-${colorScheme}`;

    test(`no host, ${size.name}, ${colorScheme}`, async () => {
      const app = await open("..", { width: size.width, height: size.height, colorScheme });
      await app.waitFor("Tern’s host did not start");
      await app.screenshot(`out/sessions-${name}-no-host.png`);
    });

    test(`a host, ${size.name}, ${colorScheme}`, async () => {
      const app = await open("..", { width: size.width, height: size.height, colorScheme });
      await app.waitFor("label:/, choose a computer$/");
      // Only the first of these runs finds the host with nothing asked of it.
      if (app.texts().includes("Nothing here yet")) {
        await app.screenshot(`out/sessions-${name}-nothing.png`);
        await app.press("label:Where: No folder");
        await app.waitFor("Where to work");
        await app.screenshot(`out/sessions-${name}-no-projects.png`);
        await app.press("label:Where: No folder");
      }
      await app.type(line, `Rename postcode to postalCode in the API and both apps (${name})`);
      await app.screenshot(`out/sessions-${name}-typing.png`);
      await app.press("label:Send");
      await app.waitFor("Looking for an agent on this host");
      await app.screenshot(`out/sessions-${name}-running.png`);
      await app.press("text:Stop");
      await app.waitFor("Stopped by you.");
      // A new session, not more about the one just stopped: leaving the open session does what the
      // bar's plus does. (This runner's window is never the active one, and macOS gives a press
      // on an inactive window's title bar to the window, so nothing in the bar can be pressed
      // here.) Beside the list, the open session's row leaves it; in one column the session has the
      // list's place, and going back as the system does returns to it.
      const leave = async (title: string) =>
        size.name === "computer" ? app.press(`text:${title} >> nth=1`) : app.back();
      await leave(`Rename postcode to postalCode in the API and both apps (${name})`);
      await app.waitFor("text:Say what you want…");
      if (size.name === "phone") await app.screenshot(`out/sessions-${name}-list.png`);
      await app.type(line, `Draft the release notes for 3.8 (${name})`);
      await app.press("label:Send");
      // This run's own session: the host still has the ones before it.
      await app.waitFor(`text:/^Nothing was done.*Draft the release notes for 3.8 \\(${name}\\)/`);
      await app.screenshot(`out/sessions-${name}-done.png`);
      // The session stopped and left is settled: folded away until asked for.
      expect(app.texts()).not.toContain("Stopped by you.");
      // With no session open, a wide window offers what there is to go back to.
      await leave(`Draft the release notes for 3.8 (${name})`);
      if (size.name === "computer") {
        await app.waitFor("text:/^Recent$/");
        await app.screenshot(`out/sessions-${name}-home.png`);
      }
      await app.press("label:/^Settled: \\d+, folded$/");
      await app.waitFor("Stopped by you.");
      await app.screenshot(`out/sessions-${name}-settled.png`);
    });

    // A real agent costs a little usage each run: one wide and light, one narrow and dark.
    if (name !== "computer-light" && name !== "phone-dark") continue;
    test(`an agent, ${size.name}, ${colorScheme}`, async () => {
      const app = await open("..", { width: size.width, height: size.height, colorScheme });
      await app.waitFor("label:/, choose a computer$/");
      await app.press("label:Where: No folder");
      await app.waitFor("label:tide-tables");
      await app.press("label:tide-tables");
      await app.waitFor("label:tide-tables, chosen");
      await app.screenshot(`out/sessions-${name}-picker.png`);
      await app.press("label:Where: tide-tables");
      await app.type(line, "Which town are these tide tables for, and when is Tuesday's high water? Show the table too.");
      await app.press("label:Send");
      await settled(app);
      // What the agent predicts comes next shows in the Line, with how to take it.
      await eventually(app, size.name === "phone" ? "text:Use" : "text:Tab");
      await app.screenshot(`out/sessions-${name}-agent.png`);
    });

    // A test of its own: a real agent's two turns do not always fit in one test's time.
    test(`an agent, asked more, ${size.name}, ${colorScheme}`, async () => {
      const app = await open("..", { width: size.width, height: size.height, colorScheme });
      await app.waitFor("label:/, choose a computer$/");
      // The session the test before this one left, newest first.
      await app.press("text:/^Which town are these tide tables for/ >> nth=0");
      // Open, its agent's prediction stands in the Line where "Say more…" would.
      await eventually(app, size.name === "phone" ? "text:Use" : "text:Tab");
      await app.type(line, "And the low water that day?");
      await app.press("label:Send");
      await settled(app);
      await app.screenshot(`out/sessions-${name}-agent-more.png`);
    });
  }
}

// The host's own screen with a device being added, from the bar's computer: the pairing code
// as a picture to scan.
for (const colorScheme of schemes) {
  test(`the devices, computer, ${colorScheme}`, async () => {
    const app = await open("..", { width: 900, height: 700, colorScheme });
    await app.waitFor("label:/, choose a computer$/");
    await app.press("label:/, choose a computer$/");
    await app.waitFor("text:/^No other devices yet/");
    await app.press("text:/^Add a device/");
    await app.waitFor("label:Pairing code, to scan");
    await new Promise((there) => setTimeout(there, 600));
    await app.screenshot(`out/sessions-computer-${colorScheme}-devices.png`);
  });
}

// A session that changed files, and its Changes opened: the page is the host's, in a web view.
for (const shot of [
  { name: "computer-light", width: 900, height: 700, colorScheme: "light" },
  { name: "computer-dark", width: 900, height: 700, colorScheme: "dark" },
  { name: "phone-light", width: 390, height: 700, colorScheme: "light" },
] as const) {
  test(`the changes, ${shot.name}`, async () => {
    const app = await open("..", { width: shot.width, height: shot.height, colorScheme: shot.colorScheme });
    await app.waitFor("label:/, choose a computer$/");
    // With no session open, a wide window offers the project to start in, and from the second
    // run on the sessions before it.
    if (shot.width >= 820) {
      await app.waitFor("label:session in tide-tables");
      await app.screenshot(`out/sessions-${shot.name}-start.png`);
    }
    await app.press("label:Where: No folder");
    await app.waitFor("label:tide-tables");
    await app.press("label:tide-tables");
    await app.press("label:Where: tide-tables");
    await app.type(line, "Please note it: Wednesday's high water, and Tuesday's corrected.");
    await app.press("label:Send");
    // One host serves every run of this: the newest session is the first on the screen.
    await app.waitFor("label:Changes, 2 files >> nth=0");
    await new Promise((there) => setTimeout(there, 900));
    await app.screenshot(`out/sessions-${shot.name}-changed.png`);
    await app.press("label:Changes, 2 files >> nth=0");
    await app.waitFor("label:Back to sessions");
    // The page loads in its web view, and asks the host for what it shows.
    await new Promise((there) => setTimeout(there, 2500));
    await app.screenshot(`out/sessions-${shot.name}-changes.png`);
    // Where else it opens: the list is looked at and nothing in it is pressed, since the
    // editors in it are this computer's own and would start.
    await app.press("label:Open somewhere else");
    await new Promise((there) => setTimeout(there, 700));
    await app.screenshot(`out/sessions-${shot.name}-open-in.png`);
  });
}

// A real agent in a mode that asks before it writes (`make shots` sets one for this part).
// What a request looks like with a choice for more than this once, on both forms: the host's
// agent is the daemon's scripted one, which asks the same thing every time.
for (const size of sizes) {
  test(`the choices, ${size.name}, light`, async () => {
    const app = await open("..", { width: size.width, height: size.height, colorScheme: "light" });
    await app.waitFor("label:/, choose a computer$/");
    await app.type(line, "Please allow it");
    await app.press("label:Send");
    await app.waitFor("text:/^Yes, always$/");
    // The card grows and fades in as it arrives: it is looked at once it is there.
    await new Promise((there) => setTimeout(there, 900));
    await app.screenshot(`out/sessions-${size.name}-light-choices.png`);
  });
}

test("a request, computer, light", async () => {
  const app = await open("..", { width: 900, height: 700, colorScheme: "light" });
  await app.waitFor("label:/, choose a computer$/");
  await app.press("label:Where: No folder");
  await app.waitFor("label:tide-tables");
  await app.press("label:tide-tables");
  await app.press("label:Where: tide-tables");
  await app.type(line, "Add Thursday to tides.csv: high 06:40, low 12:55.");
  await app.press("label:Send");
  // It needs you: what it would do, where, and the agent's own choices.
  await eventually(app, "text:/^Yes$/");
  // The card grows and fades in as it arrives: it is looked at once it is there.
  await new Promise((there) => setTimeout(there, 900));
  await app.screenshot("out/sessions-computer-light-request.png");
  await app.press("text:/^Yes$/");
  await settled(app);
  await app.screenshot("out/sessions-computer-light-allowed.png");
  // What it was allowed to do is the session's Changes: the page the host serves, opened.
  await app.waitFor("text:/^\\d+ files?$/");
  await app.screenshot("out/sessions-computer-light-agent-changed.png");
  await app.press("text:/^\\d+ files?$/");
  await app.waitFor("label:Back to sessions");
  await new Promise((there) => setTimeout(there, 2500));
  await app.screenshot("out/sessions-computer-light-agent-changes.png");
});

