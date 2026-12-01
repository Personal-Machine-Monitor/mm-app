import { describe, expect, it } from "vitest";
import type uPlot from "uplot";
import { fitRange } from "./chart";

const fit = (min: number | null, max: number | null, lo: number, hi: number) =>
  fitRange(min, max)(null as unknown as uPlot, lo, hi, "y");

describe("fitRange", () => {
  it("zooms in on a percentage but keeps at least a tenth of its range", () => {
    const [a, b] = fit(0, 100, 5, 15);
    expect(a).toBeCloseTo(2.5);
    expect(b).toBeCloseTo(17.5);
    expect(fit(0, 100, 50, 50)).toEqual([47.5, 52.5]);
  });
  it("stays inside the metric's bounds, plus a sliver so lines on them stay visible", () => {
    const [a, b] = fit(0, 100, 0, 100);
    expect(a).toBeCloseTo(-4);
    expect(b).toBeCloseTo(104);
  });
  it("barely goes below zero for values that are never negative", () => {
    expect(fit(null, null, 0, 0)[0]).toBeCloseTo(-0.04);
    expect(fit(0, 100, 0.5, 0.8)[0]).toBeCloseTo(-0.4);
    expect(fit(null, null, -5, 5)[0]).toBeLessThan(-5);
  });
});
