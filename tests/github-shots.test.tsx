import { open, test } from "nsh/test";

const cases = [
  { name: "computer-light", width: 900, height: 700, colorScheme: "light" as const, panes: true },
  { name: "computer-dark", width: 900, height: 700, colorScheme: "dark" as const, panes: true },
  { name: "phone-dark", width: 390, height: 700, colorScheme: "dark" as const, panes: false },
];

const pull = "label:Pull request #12: Fix the Tuesday times";
const issue = "label:Issue #18: Support dark theme >> nth=0";

for (const c of cases) {
  test(`github, ${c.name}`, async () => {
    const app = await open("..", { width: c.width, height: c.height, colorScheme: c.colorScheme });
    await app.waitFor("label:New session", { timeout: 20000 });
    await app.waitFor("label:GitHub", { timeout: 10000 });
    await app.wait(300);
    await app.screenshot(`out/github-${c.name}-chip.png`);

    await app.press("label:GitHub");
    await app.waitFor(pull, { timeout: 15000 });
    await app.wait(300);
    await app.screenshot(`out/github-${c.name}-pulls.png`);

    await app.press(pull);
    await app.waitFor("text:Review PR", { timeout: 15000 });
    await app.wait(300);
    await app.screenshot(`out/github-${c.name}-pr-detail.png`);

    await app.press("text:Merge PR");
    await app.waitFor("text:Confirm merge", { timeout: 10000 });
    await app.wait(300);
    await app.screenshot(`out/github-${c.name}-pr-merge.png`);
    await app.press("text:Cancel");

    if (!c.panes) {
      await app.press("label:Back to sessions");
      await app.waitFor(pull, { timeout: 10000 });
    }
    await app.press("text:Issues");
    await app.waitFor(issue, { timeout: 15000 });
    await app.wait(300);
    await app.screenshot(`out/github-${c.name}-issues.png`);

    await app.press(issue);
    await app.waitFor("text:Work on issue", { timeout: 15000 });
    await app.wait(300);
    await app.screenshot(`out/github-${c.name}-issue-detail.png`);

    if (c.panes) {
      await app.press("label:Project: All projects");
      await app.wait(400);
      await app.screenshot(`out/github-${c.name}-projects.png`);
      await app.press("label:Project: tide-tables");
      await app.wait(600);
      await app.screenshot(`out/github-${c.name}-one-project.png`);
    } else {
      await app.press("label:Back to sessions");
      await app.waitFor(issue, { timeout: 10000 });
    }
    await app.press("label:Back to sessions");
  });
}
