import { describe, expect, it } from "vitest";
import { duration, fmt, labelText, level, seriesKey } from "./format";
import { KEEP, Recent } from "./recent";

describe("fmt", () => {
  it("formats by unit, like the CLI", () => {
    expect(fmt(12.34, "%")).toBe("12.3%");
    expect(fmt(1_500_000, "By/s")).toBe("1.5 MB/s");
    expect(fmt(3 * 1024 ** 3, "By")).toBe("3.0 GiB");
    expect(fmt(512, "By")).toBe("512 B");
    expect(fmt(51.6, "Cel")).toBe("52°C");
    expect(fmt(null, "%")).toBe("–");
  });

  it("shows uptime in days and hours", () => {
    expect(duration(3 * 86400 + 4 * 3600 + 59)).toBe("3d 4h");
    expect(duration(5 * 3600 + 12 * 60)).toBe("5h 12m");
    expect(fmt(42 * 60, "s")).toBe("42m");
  });
});

describe("series keys", () => {
  it("are stable whatever the label order", () => {
    expect(seriesKey("net.bytes", { iface: "en0", direction: "rx" })).toBe(seriesKey("net.bytes", { direction: "rx", iface: "en0" }));
    expect(seriesKey("cpu.usage", {})).toBe("cpu.usage");
    expect(labelText({ mount: "/", direction: "read" })).toBe("read · /");
  });
});

describe("Recent", () => {
  it("keeps the last values per series", () => {
    const h = new Recent();
    for (let i = 0; i < KEEP + 10; i++) h.add("m", i, [{ id: "cpu.usage", labels: {}, value: i }]);
    const s = h.get("m", "cpu.usage");
    expect(s.v.length).toBe(KEEP);
    expect(s.v[0]).toBe(10);
    expect(h.get("other", "cpu.usage").v).toEqual([]);
  });
});

it("other units: speeds scale, the rest follow the number", () => {
  expect(fmt(94_300_000, "bit/s")).toBe("94.3 Mbit/s");
  expect(fmt(12.5, "ms")).toBe("12.50 ms");
  expect(fmt(32, "days")).toBe("32 days");
  expect(fmt(3.5, "1")).toBe("3.50");
  expect(fmt(3, "")).toBe("3");
});

it("levels: higher is worse, none without thresholds", () => {
  expect(level(50, 80, 95)).toBe("ok");
  expect(level(80, 80, 95)).toBe("warn");
  expect(level(97, 80, 95)).toBe("bad");
  expect(level(99, null, null)).toBe("ok");
  expect(level(null, 80, 95)).toBe("ok");
});
