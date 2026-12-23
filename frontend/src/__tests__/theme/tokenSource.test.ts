import { createThemeTokenSource } from "../../lib/theme/tokenSource";

describe("reactive theme token source", () => {
  it("exposes a versioned token snapshot", () => {
    const source = createThemeTokenSource(null);
    expect(source.getSnapshot().version).toBe(0);
    expect(source.getSnapshot().tokens.codeBackground).toBeTruthy();
    source.destroy();
  });
});
