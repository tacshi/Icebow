// Settings, the computers a device sees, and the files a Work hands over, on a real window for
// looking at: `tests/shots.sh settings` runs this against two hosts it starts and pairs, and
// writes out/settings-*.png.
import { open, test } from "nsh/test";

const sizes = [
  { name: "computer", width: 900, height: 700 },
  { name: "phone", width: 390, height: 700 },
];
const schemes = ["light", "dark"] as const;
const line = "label:Say what you want";

for (const size of sizes) {
  for (const colorScheme of schemes) {
    const name = `${size.name}-${colorScheme}`;

    test(`settings, ${size.name}, ${colorScheme}`, async () => {
      const app = await open("..", { width: size.width, height: size.height, colorScheme });
      await app.waitFor("label:Computer: This computer");
      // A button with no words says what it is for while the pointer rests on it.
      await app.hover("label:Settings");
      await app.wait(900);
      await app.screenshot(`out/settings-${name}-hint.png`);
      await app.press("label:Settings");
      await app.waitFor("This computer, as your other devices know it.");
      await app.screenshot(`out/settings-${name}-general.png`);
      for (const part of ["Appearance", "Agent", "Devices", "About"]) {
        await app.press(`text:/^${part}$/ >> nth=0`);
        await app.wait(250);
        await app.screenshot(`out/settings-${name}-${part.toLowerCase()}.png`);
      }
      await app.press("label:Close Settings");
      // On the Line: which computer the next request runs on, among those this one sees.
      await app.screenshot(`out/settings-${name}-list.png`);
      await app.press("label:Computer: This computer");
      await app.waitFor("label:Run on The studio PC");
      await app.screenshot(`out/settings-${name}-computers.png`);
      await app.press("label:Run on The studio PC");
      await app.waitFor("label:Computer: The studio PC");
      await app.type(line, `Build the Windows version and deliver it (${name})`);
      await app.press("label:Send");
      await app.waitFor("label:/^Files, /");
      await app.wait(600);
      await app.screenshot(`out/settings-${name}-handed.png`);
      await app.press("label:/^Files, /");
      await app.waitFor("label:/^Save tide tables/");
      await app.wait(400);
      await app.screenshot(`out/settings-${name}-files.png`);
      await app.press("label:/^Save tide tables/ >> nth=0");
      await app.waitFor("label:/^Show in folder tide tables/");
      await app.screenshot(`out/settings-${name}-saved.png`);
      // Back at the list, which is every computer's: each row says whose it is.
      await app.press("label:Back to Works");
      await app.wait(400);
      await app.screenshot(`out/settings-${name}-merged.png`);
      // The open Work is left without the bar's buttons, which a scripted press does not reach
      // once the Line has been typed in: by its row again on a computer, and by the system's
      // way back on a phone.
      const leave = async (title: string) => {
        if (size.name === "computer") await app.press(`id:inbox >> text:/^${title}/ >> nth=0`);
        else await app.back();
      };
      // From this computer: its agent asks the other one, and the person is asked first.
      await leave(`Build the Windows version and deliver it \\(${name}\\)`);
      await app.waitFor("label:Computer: The studio PC");
      await app.press("label:Computer: The studio PC");
      await app.waitFor("label:Run on This computer");
      await app.press("label:Run on This computer");
      await app.waitFor("label:Computer: This computer");
      await app.type(line, `delegate to The studio PC: Build the Windows version and hand it over (${name})`);
      await app.press("label:Send");
      await app.waitFor("Ask The studio PC to do this?");
      await app.wait(500);
      await app.screenshot(`out/settings-${name}-asks.png`);
      await app.press("text:/^Ask$/");
      await app.waitFor("text:/^The studio PC finished: /");
      await app.wait(1500);
      await app.screenshot(`out/settings-${name}-asked.png`);
      // An "@" offers this computer's other Works, and the one chosen goes with what is said.
      await leave(`delegate to The studio PC: .*\\(${name}\\)`);
      await app.waitFor("label:Computer: This computer");
      await app.type(line, "Do the same as @Build");
      await app.waitFor("label:/^Point at /");
      await app.wait(300);
      await app.screenshot(`out/settings-${name}-at.png`);
      await app.press("label:/^Point at / >> nth=0");
      await app.waitFor("label:/^Pointed at: /");
      await app.wait(300);
      await app.screenshot(`out/settings-${name}-along.png`);
    });
  }
}
