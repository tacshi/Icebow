import { open, test } from "nsh/test";

const sizes = [
  { name: "computer", width: 900, height: 700 },
  { name: "phone", width: 390, height: 700 },
];
const schemes = ["light", "dark"] as const;
const line = "label:Say what you want";

async function shows(app: any, selector: string): Promise<boolean> {
  try {
    await app.waitFor(selector, { timeout: 800 });
    return true;
  } catch {
    return false;
  }
}

for (const size of sizes) {
  for (const colorScheme of schemes) {
    const name = `${size.name}-${colorScheme}`;

    test(`settings, ${size.name}, ${colorScheme}`, async () => {
      const app = await open("..", { width: size.width, height: size.height, colorScheme });
      await app.waitFor("label:New session");
      await app.hover("label:Settings");
      await app.wait(900);
      await app.screenshot(`out/settings-${name}-hint.png`);
      await app.press("label:Settings");
      await app.waitFor("text:/^Saved to Downloads$/");
      await app.screenshot(`out/settings-${name}-general.png`);
      for (const part of ["Appearance", "Agents", "Permissions", "Projects", "Devices", "About"]) {
        await app.press(`text:/^${part}$/ >> nth=0`);
        await app.wait(250);
        await app.screenshot(`out/settings-${name}-${part.toLowerCase()}.png`);
        if (part === "Projects" && (await shows(app, "id:settings-body >> text:/^The studio PC$/"))) {
          await app.waitFor("id:settings-body >> label:GitHub integration");
          await app.press("id:settings-body >> text:/^The studio PC$/");
          await app.waitFor("id:settings-body >> text:/^windows-build$/");
          await app.wait(250);
          await app.screenshot(`out/settings-${name}-projects-remote.png`);
        }
        if (part === "Agents" && (await shows(app, "label:/^Model: /"))) {
          await app.press("label:/^Model: / >> nth=0");
          await app.waitFor("text:/^Slower, for hard work$/");
          await app.wait(250);
          await app.screenshot(`out/settings-${name}-pick.png`);
          await app.press("label:/^Model: / >> nth=0");
          await app.wait(250);
        }
      }
      await app.press("label:Close Settings");
      await app.screenshot(`out/settings-${name}-list.png`);
      await app.press("label:/^Where: Just chat/");
      await app.waitFor("label:The studio PC");
      await app.waitFor("label:windows-build");
      await app.wait(250);
      await app.screenshot(`out/settings-${name}-where.png`);
      await app.press("label:windows-build");
      await app.waitFor("label:Where: windows-build, on The studio PC");
      await app.press("label:Where: windows-build, on The studio PC");
      await app.wait(300);
      await app.type(line, `Build the Windows version and deliver it (${name})`);
      await app.press("label:Send");
      await app.waitFor("id:open-results");
      await app.wait(600);
      await app.screenshot(`out/settings-${name}-handed.png`);
      if (await shows(app, "label:/^Agent: /")) {
        await app.press("label:/^Agent: /");
        await app.waitFor("text:/^For this session$/");
        await app.wait(250);
        await app.screenshot(`out/settings-${name}-work-settings.png`);
        await app.press("label:Plan only");
        await app.waitFor("label:Mode: Plan only");
        await app.wait(250);
        await app.screenshot(`out/settings-${name}-work-setting.png`);
        await app.press("label:/^Agent: /");
        await app.wait(250);
      }
      await app.press("id:open-results");
      await app.press("label:/^Files, /");
      await app.waitFor("label:/^Save tide tables/");
      await app.wait(400);
      await app.screenshot(`out/settings-${name}-files.png`);
      await app.press("label:/^Save tide tables/ >> nth=0");
      await app.waitFor("label:/^Show in folder tide tables/");
      await app.screenshot(`out/settings-${name}-saved.png`);
      await app.press("label:Back to sessions");
      await app.wait(400);
      await app.screenshot(`out/settings-${name}-merged.png`);
    });

    test(`going along, ${size.name}, ${colorScheme}`, async () => {
      const app = await open("..", { width: size.width, height: size.height, colorScheme });
      await app.waitFor("label:New session");
      const leave = async () => {
        if (size.name === "computer") await app.press("label:New session");
        else await app.back();
      };
      await app.type(line, `delegate to The studio PC: Build the Windows version and hand it over (${name})`);
      await app.press("label:Send");
      await app.waitFor("Ask The studio PC to do this?");
      await app.wait(400);
      await app.screenshot(`out/settings-${name}-asks.png`);
      await app.press("text:/^Ask$/");
      await app.waitFor("text:/^The studio PC finished: /");
      await app.wait(800);
      await app.screenshot(`out/settings-${name}-asked.png`);
      await leave();
      await app.waitFor("label:New session");
      await app.type(line, "Do the same as @deliver");
      await app.waitFor("label:/^Point at /");
      await app.wait(300);
      await app.screenshot(`out/settings-${name}-at.png`);
      await app.press("label:/^Point at / >> nth=0");
      await app.waitFor("label:/^Pointed at: /");
      await app.wait(300);
      await app.screenshot(`out/settings-${name}-along.png`);
      await app.dropFiles(line, ["file:///tmp/gannet-shots/tide%20chart.png"]);
      await app.waitFor("label:Attached: tide chart.png");
      await app.type(line, ` with this chart (${name})`);
      await app.press("label:Send");
      await app.wait(1200);
      await app.screenshot(`out/settings-${name}-sent.png`);
      await app.press("id:open-results");
      await app.waitFor("label:Attached, 1 file");
      await app.press("label:Attached, 1 file");
      await app.waitFor("label:Picture: tide chart.png");
      await app.wait(1200);
      await app.screenshot(`out/settings-${name}-attached.png`);
    });
  }
}
