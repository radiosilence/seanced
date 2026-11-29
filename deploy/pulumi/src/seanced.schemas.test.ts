import { describe, expect, it } from "vitest";
import { SeancedConfSchema, insideMediaRoot } from "./seanced.schemas.ts";

const base = { mediaRoot: "/mnt/kontent", library: "/mnt/kontent/music", downloads: "/mnt/kontent/slsk" };

describe("SeancedConfSchema", () => {
  it("fills defaults", () => {
    const c = SeancedConfSchema.parse(base);
    expect(c.listenPort).toBe(2240);
    expect(c.statePath).toBe("/var/lib/slsk");
    expect(insideMediaRoot(c)).toBe(true);
  });

  it("refuses relative paths, which would mount the wrong thing silently", () => {
    expect(() => SeancedConfSchema.parse({ ...base, library: "music" })).toThrow();
  });

  it("knows when a path is outside the one volume it mounts", () => {
    expect(insideMediaRoot(SeancedConfSchema.parse({ ...base, downloads: "/srv/dl" }))).toBe(false);
    expect(insideMediaRoot(SeancedConfSchema.parse({ ...base, library: "/mnt/kontentx/music" }))).toBe(false);
  });

  it("refuses privileged ports and unknown keys", () => {
    expect(() => SeancedConfSchema.parse({ ...base, listenPort: 80 })).toThrow();
    expect(() => SeancedConfSchema.parse({ ...base, roots: [] })).toThrow();
  });
});
