import { evaluateContrast } from "../../lib/theme/contrast";
import { CVD_SAFE_TOKENS, CONTRAST_REQUIREMENTS, DIFF_CONTRAST_REQUIREMENTS } from "../../lib/theme/tokens";

describe("colour-vision-safe theme", () => {
  it("passes the code and diff contrast contract", () => {
    expect(evaluateContrast(CVD_SAFE_TOKENS, CONTRAST_REQUIREMENTS).passes).toBe(true);
    expect(evaluateContrast(CVD_SAFE_TOKENS, DIFF_CONTRAST_REQUIREMENTS).passes).toBe(true);
  });
});
