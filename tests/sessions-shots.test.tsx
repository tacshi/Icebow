import { open, test } from "nsh/test";

const sizes = [
  { name: "computer", width: 900, height: 700 },
  { name: "phone", width: 390, height: 700 },
];
const schemes = ["light", "dark"] as const;
const line = "label:Say what you want";

type App = Awaited<ReturnType<typeof open>>;

async function eventually(app: App, selector: string) {
  for (let tries = 0; ; tries++) {
    try {
      return await app.waitFor(selector);
    } catch (error) {
      if (tries >= 40) throw error;
    }
  }
}

const stop = "label:/^Stop$/";

async function settled(app: App) {
  await eventually(app, stop);
  await eventually(app, "label:/^Send$/");
}

for (const size of sizes) {
  for (const colorScheme of schemes) {
    const name = `${size.name}-${colorScheme}`;

    test(`no host, ${size.name}, ${colorScheme}`, async () => {
      const app = await open("..", { width: size.width, height: size.height, colorScheme });
      await app.waitFor("Gannet’s host did not start");
      await app.screenshot(`out/sessions-${name}-no-host.png`);
    });

    test(`a host, ${size.name}, ${colorScheme}`, async () => {
      const app = await open("..", { width: size.width, height: size.height, colorScheme });
      await app.waitFor("label:New session");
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
      await app.press(stop);
      await app.waitFor("Stopped by you.");
      const leave = async (title: string) =>
        size.name === "computer" ? app.press(`text:${title} >> nth=1`) : app.keyboard.press("mod+[");
      await leave(`Rename postcode to postalCode in the API and both apps (${name})`);
      await app.waitFor("text:/^​?Say what you want/");
      if (size.name === "phone") await app.screenshot(`out/sessions-${name}-list.png`);
      await app.type(line, `Draft the release notes for 3.8 (${name})`);
      await app.press("label:Send");
      await app.waitFor(`text:/^Nothing was done.*Draft the release notes for 3.8 \\(${name}\\)/`);
      await app.screenshot(`out/sessions-${name}-done.png`);
      await leave(`Draft the release notes for 3.8 (${name})`);
      if (size.name === "computer") {
        await app.waitFor("text:/^​?Say what you want/");
        await app.screenshot(`out/sessions-${name}-home.png`);
      }
      await app.waitFor("text:/^Done$/");
      await app.waitFor("Stopped by you.");
      await app.screenshot(`out/sessions-${name}-ended.png`);
      await app.keyboard.press("mod+f");
      await app.waitFor("id:search");
      await app.type("id:search", "release");
      await app.waitFor("text:/^Found$/");
      await app.screenshot(`out/sessions-${name}-search.png`);
      await app.press("label:Stop searching");
    });

    test(`a host, what is pasted, ${size.name}, ${colorScheme}`, async () => {
      const app = await open("..", { width: size.width, height: size.height, colorScheme });
      await app.waitFor("label:New session");
      await app.paste(line, { files: ["/tmp/gannet-shots/tide chart.png"] });
      await app.waitFor("label:Attached: Pasted image.png");
      await app.paste(line, { text: "tide notes.txt", uris: ["file:///tmp/gannet-shots/tide%20notes.txt"] });
      await app.waitFor("label:Attached: tide notes.txt");
      await app.type(line, "Mark Thursday’s high water on this chart");
      await app.wait(600);
      await app.screenshot(`out/sessions-${name}-pasted.png`);
      await app.paste(line, { files: ["/tmp/gannet-shots/tide chart.png"] });
      await app.waitFor("label:Attached: Pasted image 2.png");
      await app.press("label:Look at Pasted image.png");
      await app.waitFor("text:/^1 of 2$/");
      await app.wait(600);
      await app.screenshot(`out/sessions-${name}-pictures.png`);
      await app.press("label:Back to sessions");
    });

    if (name !== "computer-light" && name !== "phone-dark") continue;
    test(`an agent, ${size.name}, ${colorScheme}`, async () => {
      const app = await open("..", { width: size.width, height: size.height, colorScheme });
      await app.waitFor("label:New session");
      await app.press("label:Where: No folder");
      await app.waitFor("label:tide-tables");
      await app.press("label:tide-tables");
      await app.waitFor("label:tide-tables, chosen");
      await app.screenshot(`out/sessions-${name}-picker.png`);
      await app.press("label:Where: tide-tables, branch main");
      await app.type(line, "Which town are these tide tables for, and when is Tuesday's high water? Show the table too.");
      await app.press("label:Send");
      await settled(app);
      await eventually(app, size.name === "phone" ? "text:Use" : "text:Tab");
      await app.screenshot(`out/sessions-${name}-agent.png`);
    });

    test(`an agent, asked more, ${size.name}, ${colorScheme}`, async () => {
      const app = await open("..", { width: size.width, height: size.height, colorScheme });
      await app.waitFor("label:New session");
      await app.press("text:/^Which town are these tide tables for/ >> nth=0");
      await eventually(app, size.name === "phone" ? "text:Use" : "text:Tab");
      await app.type(line, "And the low water that day?");
      await app.press("label:Send");
      await settled(app);
      await app.screenshot(`out/sessions-${name}-agent-more.png`);
    });
  }
}

for (const size of sizes) {
  test(`the history, ${size.name}`, async () => {
    const app = await open("..", { width: size.width, height: size.height + 60, colorScheme: "light" });
    const said = "label:/^Say /";
    await app.waitFor("label:New session");
    await app.type(line, "Look around the tide tables");
    await app.press("label:Send");
    await eventually(app, "text:/^Worked for /");
    await app.type(said, "Build it in the background and keep it");
    await app.press("label:Send");
    await eventually(app, "id:in-background");
    await app.wait(600);
    await app.screenshot(`out/history-${size.name}-background.png`);
    await app.press("id:in-background");
    await eventually(app, "text:/Linking/");
    await app.screenshot(`out/history-${size.name}-details.png`);
    await app.press("label:Close");
    await app.type(said, "Now work steadily on the README");
    await app.press("label:Send");
    await eventually(app, "id:live-work");
    await app.wait(600);
    await app.screenshot(`out/history-${size.name}-live.png`);
    await app.press("text:/^Worked for / >> nth=0");
    await eventually(app, "text:Read README.md");
    await app.screenshot(`out/history-${size.name}-opened.png`);
  });
}

for (const colorScheme of schemes) {
  test(`the devices, computer, ${colorScheme}`, async () => {
    const app = await open("..", { width: 900, height: 700, colorScheme });
    await app.waitFor("label:New session");
    await app.press("label:Settings");
    await app.press("text:/^Devices$/ >> nth=0");
    await app.waitFor("text:/^No other devices yet/");
    await app.press("text:/^Add a device/");
    await app.waitFor("label:Pairing code, to scan");
    await new Promise((there) => setTimeout(there, 600));
    await app.screenshot(`out/sessions-computer-${colorScheme}-devices.png`);
  });
}

for (const shot of [
  { name: "computer-light", width: 900, height: 700, colorScheme: "light" },
  { name: "computer-dark", width: 900, height: 700, colorScheme: "dark" },
  { name: "phone-light", width: 390, height: 700, colorScheme: "light" },
] as const) {
  test(`the changes, ${shot.name}`, async () => {
    const app = await open("..", { width: shot.width, height: shot.height, colorScheme: shot.colorScheme });
    await app.waitFor("label:New session");
    if (shot.width >= 820) {
      await app.waitFor("label:session in tide-tables");
      await app.screenshot(`out/sessions-${shot.name}-start.png`);
    }
    await app.press("label:Where: No folder");
    await app.waitFor("label:tide-tables");
    await app.press("label:tide-tables");
    await app.press("label:Where: tide-tables, branch main");
    await app.type(line, "Please note it: Wednesday's high water, and Tuesday's corrected.");
    await app.press("label:Send");
    await app.waitFor("id:open-results");
    await new Promise((there) => setTimeout(there, 900));
    await app.screenshot(`out/sessions-${shot.name}-changed.png`);
    await app.press("id:open-results");
    await app.waitFor("label:Changes, 2 files");
    await new Promise((there) => setTimeout(there, 600));
    await app.screenshot(`out/sessions-${shot.name}-results.png`);
    await app.press("label:Changes, 2 files");
    await app.waitFor("label:Back to sessions");
    await new Promise((there) => setTimeout(there, 2500));
    await app.screenshot(`out/sessions-${shot.name}-changes.png`);
    await app.press("label:Open somewhere else");
    await new Promise((there) => setTimeout(there, 700));
    await app.screenshot(`out/sessions-${shot.name}-open-in.png`);
  });
}

for (const colorScheme of schemes) {
  test(`the results, computer, ${colorScheme}`, async () => {
    const app = await open("..", { width: 900, height: 700, colorScheme });
    await app.waitFor("label:New session");
    await app.press("label:Where: No folder");
    await app.waitFor("label:tide-tables");
    await app.press("label:tide-tables");
    await app.press("label:Where: tide-tables, branch main");
    await app.type(line, "Please note it and deliver the build");
    await app.press("label:Send");
    await app.waitFor("id:open-results");
    await eventually(app, "text:/^Worked for /");
    await app.type("label:/^Say /", "Build it in the background and keep it");
    await app.press("label:Send");
    await eventually(app, "id:in-background");
    await app.waitFor("id:todos >> nth=1");
    await app.wait(2500);
    await app.screenshot(`out/results-computer-${colorScheme}-running.png`);
  });
}

for (const size of sizes) {
  test(`the choices, ${size.name}, light`, async () => {
    const app = await open("..", { width: size.width, height: size.height, colorScheme: "light" });
    await app.waitFor("label:New session");
    await app.type(line, "Please allow it");
    await app.press("label:Send");
    await app.waitFor("text:/^Yes, always$/");
    await new Promise((there) => setTimeout(there, 900));
    await app.screenshot(`out/sessions-${size.name}-light-choices.png`);
  });
}

test("a request, computer, light", async () => {
  const app = await open("..", { width: 900, height: 700, colorScheme: "light" });
  await app.waitFor("label:New session");
  await app.press("label:Where: No folder");
  await app.waitFor("label:tide-tables");
  await app.press("label:tide-tables");
  await app.press("label:Where: tide-tables, branch main");
  await app.type(line, "Add Thursday to tides.csv: high 06:40, low 12:55.");
  await app.press("label:Send");
  await eventually(app, "text:/^Yes$/");
  await new Promise((there) => setTimeout(there, 900));
  await app.screenshot("out/sessions-computer-light-request.png");
  await app.press("text:/^Yes$/");
  await settled(app);
  await app.screenshot("out/sessions-computer-light-allowed.png");
  await app.waitFor("text:/^\\d+ files?$/");
  await app.screenshot("out/sessions-computer-light-agent-changed.png");
  await app.press("text:/^\\d+ files?$/");
  await app.waitFor("label:Back to sessions");
  await new Promise((there) => setTimeout(there, 2500));
  await app.screenshot("out/sessions-computer-light-agent-changes.png");
});

