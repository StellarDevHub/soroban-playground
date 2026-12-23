import { rankSpotlightActions, recordSpotlightUsage, resetSpotlightUsage, type SpotlightAction } from "../../lib/spotlightRegistry";

const actions: SpotlightAction[] = [
  { id: "old", title: "Compile contract", group: "Build" },
  { id: "hot", title: "Compile project", group: "Build" },
];

describe("spotlight frecency", () => {
  it("promotes a frequently used action with reciprocal-rank fusion", () => {
    const usage = recordSpotlightUsage("hot", null, 1_000);
    const results = rankSpotlightActions(actions, "compile", { usage, now: 1_000 });
    expect(results[0].action.id).toBe("hot");
  });

  it("supports privacy reset", () => {
    const storage = { removeItem: jest.fn() } as unknown as Storage;
    resetSpotlightUsage(storage);
    expect(storage.removeItem).toHaveBeenCalled();
  });
});
