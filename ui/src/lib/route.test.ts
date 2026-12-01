import { describe, expect, it } from "vitest";
import { fleetHref, machineHref, parseRoute } from "./route";

const ID = "a".repeat(64);

describe("parseRoute", () => {
  it("reads machine pages with an optional tab and range", () => {
    expect(parseRoute(`#/machine/${ID}`)).toEqual({ screen: "machine", id: ID, tab: undefined, range: undefined });
    expect(parseRoute(`#/machine/${ID}/cpu/24h`)).toEqual({ screen: "machine", id: ID, tab: "cpu", range: "24h" });
  });
  it("reads login links and the screens", () => {
    expect(parseRoute("#login=abc123&to=/pairing")).toEqual({ screen: "login", code: "abc123", to: "/pairing" });
    expect(parseRoute("#login=abc123")).toEqual({ screen: "login", code: "abc123", to: "/" });
    expect(parseRoute("#/events")).toEqual({ screen: "events" });
    expect(parseRoute("#/help")).toEqual({ screen: "help" });
    expect(parseRoute("#/settings")).toEqual({ screen: "settings", tab: undefined });
    expect(parseRoute("#/pairing/join")).toEqual({ screen: "pairing", tab: "join" });
    expect(parseRoute("#/nonsense")).toEqual({ screen: "fleet" });
  });
  it("round-trips fleet searches", () => {
    expect(parseRoute(fleetHref("linux agent"))).toEqual({ screen: "fleet", q: "linux agent" });
    expect(parseRoute("#/fleet?q=%E0")).toEqual({ screen: "fleet", q: "%E0" });
    expect(fleetHref("  ")).toBe("#/");
  });
  it("round-trips machine links, leaving live out of the URL", () => {
    expect(machineHref(ID)).toBe(`#/machine/${ID}`);
    expect(machineHref(ID, "cpu", "live")).toBe(`#/machine/${ID}/cpu`);
    expect(parseRoute(machineHref(ID, "cpu", "7d"))).toMatchObject({ tab: "cpu", range: "7d" });
  });
  it("keeps the script on the My scripts tab", () => {
    expect(machineHref(ID, "scripts", "24h", "web-check")).toBe(`#/machine/${ID}/scripts/web-check/24h`);
    expect(parseRoute(machineHref(ID, "scripts", "24h", "web-check"))).toMatchObject({ tab: "scripts", script: "web-check", range: "24h" });
    expect(parseRoute(`#/machine/${ID}/scripts`)).toMatchObject({ tab: "scripts", script: undefined });
    expect(machineHref(ID, "cpu", "24h", "ping")).toBe(`#/machine/${ID}/cpu/24h`);
  });
});
