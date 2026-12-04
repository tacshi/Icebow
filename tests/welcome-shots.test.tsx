import { open, test } from "nsh/test";

// Setting Gannet up the first time it opens on a computer: where agents work, then each step.
test("welcome, where agents work", async () => {
  const app = await open("..", { width: 1100, height: 700, colorScheme: "light" });
  await app.waitFor("Where will your agents work?");
  await app.wait(600);
  await app.screenshot("out/welcome-role.png");
});

test("welcome, the steps", async () => {
  const app = await open("..", { width: 1100, height: 700, colorScheme: "light" });
  await app.waitFor("Your agents");
  await app.wait(800);
  await app.screenshot("out/welcome-agents.png");
  await app.press("id:welcome-skip");
  await app.waitFor("Pick up where you left off");
  await app.waitFor("text:/^Bring in \\d+ sessions?$/");
  await app.wait(600);
  await app.screenshot("out/welcome-history.png");
  await app.press("id:welcome-go");
  await app.waitFor("Let agents do more");
  await app.wait(1200);
  await app.screenshot("out/welcome-permissions.png");
  await app.press("id:welcome-go");
  await app.waitFor("Take it with you");
  await app.wait(600);
  await app.screenshot("out/welcome-phone.png");
  await app.press("id:welcome-go");
  await app.waitFor("text:/^Settled$/");
  await app.wait(800);
  await app.screenshot("out/welcome-home.png");
});
