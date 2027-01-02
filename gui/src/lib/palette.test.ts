import { expect, test } from "vitest";
import { lineColors } from "./palette";

const all = Array.from({ length: 12 }, (_, i) => 100 + i);

test("a node keeps its colour whichever others are shown", () => {
  expect(lineColors(all, all).get(102)).toBe("var(--c3)");
  expect(lineColors(all, [102]).get(102)).toBe("var(--c3)");
  expect(lineColors(all, [102, 105]).get(105)).toBe("var(--c6)");
});

test("nodes past the eighth take what is free, and no colour comes twice", () => {
  const colors = lineColors(all, [100, 110, 111]);
  expect([...colors.entries()]).toEqual([
    [100, "var(--c1)"],
    [110, "var(--c2)"],
    [111, "var(--c3)"],
  ]);
  const most = lineColors(all, all);
  expect(most.size).toBe(8);
  expect(new Set(most.values()).size).toBe(8);
  expect(most.has(108)).toBe(false);
});
