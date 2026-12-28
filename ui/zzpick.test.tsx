import { expect, open, test } from "nsh/test";

for (const width of [1000, 400]) {
  test(`pick ${width}`, async () => {
    const app = await open("./zzpick.tsx", { platform: "windows", width, height: 500 });
    await app.waitFor("Row2");
    await app.press("label:Select Row2");
    await app.waitFor("text:/picked=2;opened=;/");
    await app.press("label:Select all");
    await app.waitFor("text:/picked=2,1,3;opened=;/");
    await app.press("label:Select all");
    await app.waitFor("text:/picked=;opened=;/");
    await app.press("text:Row3");
    await app.waitFor("text:/opened=Row3;/");
    if (width > 760) expect(app.texts()).toContain("Name");
  });
}
