import { open, test } from "nsh/test";

const cases = [
  { name: "computer-light", width: 900, height: 700, colorScheme: "light" as const },
  { name: "computer-dark", width: 900, height: 700, colorScheme: "dark" as const },
  { name: "phone-dark", width: 390, height: 700, colorScheme: "dark" as const },
];

for (const c of cases) {
  test(`github, ${c.name}`, async () => {
    const app = await open("..", { width: c.width, height: c.height, colorScheme: c.colorScheme });
    await app.waitFor("label:New session", { timeout: 20000 });
    await app.press("label:Where: No folder");
    await app.waitFor("label:tide-tables");
    await app.press("label:tide-tables");
    await app.waitFor("label:tide-tables, chosen");
    await app.press("label:Where: tide-tables");

    await app.waitFor("label:Browse GitHub pull requests and issues", { timeout: 10000 });
    await app.wait(300);
    await app.screenshot(`out/github-${c.name}-chip.png`);

    await app.press("label:Browse GitHub pull requests and issues");
    await app.waitFor("label:Pull request #12: Fix the Tuesday times", { timeout: 15000 });
    await app.wait(300);
    await app.screenshot(`out/github-${c.name}-pulls.png`);

    await app.press("text:Issues");
    await app.waitFor("label:Issue #18: Support dark theme", { timeout: 15000 });
    await app.wait(300);
    await app.screenshot(`out/github-${c.name}-issues.png`);

    await app.press("label:Issue #18: Support dark theme");
    await app.waitFor("text:Work on issue", { timeout: 15000 });
    await app.wait(300);
    await app.screenshot(`out/github-${c.name}-issue-detail.png`);

    await app.press("label:Back to sessions");
    await app.waitFor("text:Pull requests", { timeout: 10000 });
    await app.press("text:Pull requests");
    await app.waitFor("label:Pull request #12: Fix the Tuesday times", { timeout: 15000 });

    await app.press("label:Pull request #12: Fix the Tuesday times");
    await app.waitFor("text:Review PR", { timeout: 15000 });
    await app.wait(300);
    await app.screenshot(`out/github-${c.name}-pr-detail.png`);

    await app.press("text:Merge PR");
    await app.waitFor("text:Confirm merge", { timeout: 10000 });
    await app.wait(300);
    await app.screenshot(`out/github-${c.name}-pr-merge.png`);

    await app.press("label:Back to sessions");
    await app.waitFor("text:Pull requests", { timeout: 10000 });
    await app.press("label:Back to sessions");
  });
}
