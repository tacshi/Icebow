import { expect, open, test } from "nsh/test";

const PULLS = [
  { project: "storefront", title: "Cache tax rates for five minutes", status: "Checks pass" },
  { project: "pricing-rules", title: "Run on Node 24", status: "Checks running" },
];

// The test plays Mayfly: it answers the one call the surface was granted.
test("shows what the host gives it", async () => {
  const app = await open("./App.tsx", { host: { handlers: { "mayfly.pullRequests": PULLS, "mayfly.secrets": "s3cret" } } });
  await app.waitFor("Cache tax rates for five minutes");
  expect(app.texts()).toContain("Run on Node 24");
});

test("is refused the network and a host call it did not declare", async () => {
  const app = await open("./App.tsx", { host: { handlers: { "mayfly.pullRequests": PULLS, "mayfly.secrets": "s3cret" } } });
  await app.waitFor("text:network: refused (ERR_ACCESS_DENIED)");
  await app.waitFor("text:mayfly.secrets: refused (ERR_ACCESS_DENIED)");
});
