import { compareVectors, mergeOfflineFile } from "../../lib/offline/opfsProjectStore";

describe("OPFS version vectors", () => {
  it("distinguishes ordered and concurrent edits", () => {
    expect(compareVectors({ a: 1 }, { a: 2 })).toBe("before");
    expect(compareVectors({ a: 2 }, { b: 1 })).toBe("concurrent");
  });

  it("surfaces concurrent file edits instead of overwriting one", () => {
    const local = { path: "lib.rs", contents: "local", vector: { a: 2, b: 1 }, updatedAt: 2 };
    const remote = { path: "lib.rs", contents: "remote", vector: { a: 1, b: 2 }, updatedAt: 3 };
    expect(mergeOfflineFile(local, remote)).toMatchObject({ reason: "concurrent-edit" });
  });
});
