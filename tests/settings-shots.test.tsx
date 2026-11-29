// Settings, the computers a device sees, and the files a session hands over, on a real window for
// looking at: `tests/shots.sh settings` runs this against two hosts it starts and pairs, and
// writes out/settings-*.png.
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
      await app.waitFor("label:/, choose a computer$/");
      // A button with no words says what it is for while the pointer rests on it.
      await app.hover("label:Settings");
      await app.wait(900);
      await app.screenshot(`out/settings-${name}-hint.png`);
      await app.press("label:Settings");
      await app.waitFor("This computer, as your other devices know it.");
      await app.screenshot(`out/settings-${name}-general.png`);
      for (const part of ["Appearance", "Agent", "Permissions", "Devices", "About"]) {
        await app.press(`text:/^${part}$/ >> nth=0`);
        await app.wait(250);
        await app.screenshot(`out/settings-${name}-${part.toLowerCase()}.png`);
        // The agent's own settings are there once it has taken a turn, which is so from the
        // second run on: the list behind one of them.
        if (part === "Agent" && (await shows(app, "label:/^Model: /"))) {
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
      // The bar's computer: every computer this device sees, a way to add one, and this
      // computer's devices. The PC takes the Line there, and where is among its folders.
      await app.press("label:/, choose a computer$/");
      await app.waitFor("label:The studio PC");
      await app.wait(250);
      await app.screenshot(`out/settings-${name}-computers.png`);
      await app.press("label:The studio PC");
      await app.waitFor("label:The studio PC, choose a computer");
      await app.press("label:Where: No folder");
      await app.waitFor("label:windows-build");
      await app.screenshot(`out/settings-${name}-where.png`);
      await app.press("label:windows-build");
      await app.waitFor("label:Where: windows-build");
      // The list stays open while folders are ticked: its chip closes it.
      await app.press("label:Where: windows-build");
      await app.wait(300);
      await app.type(line, `Build the Windows version and deliver it (${name})`);
      await app.press("label:Send");
      await app.waitFor("label:/^Files, /");
      await app.wait(600);
      await app.screenshot(`out/settings-${name}-handed.png`);
      // The agent's own settings for this session, behind a button on the Line, and what one of
      // them can be set to.
      if (await shows(app, "label:/^The agent\u2019s settings/")) {
        await app.press("label:/^The agent\u2019s settings/");
        await app.waitFor("text:/^For this session$/");
        await app.wait(250);
        await app.screenshot(`out/settings-${name}-work-settings.png`);
        await app.press("label:/^Mode: /");
        await app.waitFor("label:As in Settings");
        await app.wait(250);
        await app.screenshot(`out/settings-${name}-work-setting.png`);
        await app.press("label:Plan only");
        await app.waitFor("label:Mode: Plan only");
        await app.press("label:/^The agent\u2019s settings/");
        await app.wait(250);
      }
      await app.press("label:/^Files, /");
      await app.waitFor("label:/^Save tide tables/");
      await app.wait(400);
      await app.screenshot(`out/settings-${name}-files.png`);
      await app.press("label:/^Save tide tables/ >> nth=0");
      await app.waitFor("label:/^Show in folder tide tables/");
      await app.screenshot(`out/settings-${name}-saved.png`);
      // Back at the list, which is every computer's: each row says whose it is.
      await app.press("label:Back to sessions");
      await app.wait(400);
      await app.screenshot(`out/settings-${name}-merged.png`);
    });

    // What goes with what is said, and one computer's agent asking the other: a second run
    // on the same hosts, which begins with no session open and the Line on this computer.
    test(`going along, ${size.name}, ${colorScheme}`, async () => {
      const app = await open("..", { width: size.width, height: size.height, colorScheme });
      await app.waitFor("label:/, choose a computer$/");
      // The open session is left without the bar's buttons, which a scripted press does not
      // reach once the Line has been typed in: by its row again on a computer, and by the
      // system's way back on a phone.
      const leave = async (title: string) => {
        if (size.name === "computer") await app.press(`id:inbox >> text:/^${title}/ >> nth=0`);
        else await app.back();
      };
      // From this computer: its agent asks the other one, and the person is asked first.
      await app.type(line, `delegate to The studio PC: Build the Windows version and hand it over (${name})`);
      await app.press("label:Send");
      await app.waitFor("Ask The studio PC to do this?");
      await app.wait(400);
      await app.screenshot(`out/settings-${name}-asks.png`);
      await app.press("text:/^Ask$/");
      await app.waitFor("text:/^The studio PC finished: /");
      await app.wait(800);
      await app.screenshot(`out/settings-${name}-asked.png`);
      // An "@" offers the other sessions of every computer, and the one chosen goes with what
      // is said: here one that is on the other computer.
      await leave(`delegate to The studio PC: .*\\(${name}\\)`);
      await app.waitFor("label:/, choose a computer$/");
      await app.type(line, "Do the same as @deliver");
      await app.waitFor("label:/^Point at /");
      await app.wait(300);
      await app.screenshot(`out/settings-${name}-at.png`);
      await app.press("label:/^Point at / >> nth=0");
      await app.waitFor("label:/^Pointed at: /");
      await app.wait(300);
      await app.screenshot(`out/settings-${name}-along.png`);
      // A picture let go over the Line goes with what is said, and is the session's to look at
      // from then on, on any device.
      await app.dropFiles(line, ["file:///tmp/tern-shots/tide%20chart.png"]);
      await app.waitFor("label:Attached: tide chart.png");
      await app.type(line, ` with this chart (${name})`);
      await app.press("label:Send");
      await app.waitFor("label:Attached, tide chart.png");
      await app.wait(600);
      await app.screenshot(`out/settings-${name}-sent.png`);
      await app.press("label:Attached, tide chart.png");
      await app.waitFor("label:Picture: tide chart.png");
      await app.wait(1200);
      await app.screenshot(`out/settings-${name}-attached.png`);
    });
  }
}
