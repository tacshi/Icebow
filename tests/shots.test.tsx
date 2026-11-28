// The gallery on a real window, for looking at: `make shots` runs this on macOS and writes
// out/*.png. It needs a platform to draw the app, so it is not part of `make test`.
import { expect, open, test } from "nsh/test";

const sizes = [
  { name: "computer", width: 900, height: 700 },
  { name: "phone", width: 390, height: 700 },
];

for (const size of sizes) {
  for (const colorScheme of ["light", "dark"] as const) {
    test(`the gallery, ${size.name}, ${colorScheme}`, async () => {
      const app = await open("..", { width: size.width, height: size.height, colorScheme });
      expect(app.texts()).toContain("Mayfly");
      expect(app.texts()).toContain("Add a cache to the tax lookup");
      // The window is as tall as the screen allows, so the page is taken a part at a time.
      for (const part of [1, 2, 3, 4, 5]) {
        await app.screenshot(`out/gallery-${size.name}-${colorScheme}-${part}.png`);
        await app.scroll("id:page", 620);
      }
    });
  }
}
