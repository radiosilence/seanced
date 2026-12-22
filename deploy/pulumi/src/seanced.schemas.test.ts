import { describe, expect, it } from "vitest";
import { SeancedConfSchema, insideMediaRoot, networkEnv } from "./seanced.schemas.ts";
import { APP_VERSION } from "./versions.ts";

const base = { mediaRoot: "/mnt/kontent", library: "/mnt/kontent/music", downloads: "/mnt/kontent/slsk" };

describe("SeancedConfSchema", () => {
  it("fills defaults", () => {
    const c = SeancedConfSchema.parse(base);
    expect(c.listenPort).toBe(2240);
    expect(c.statePath).toBe("/var/lib/slsk");
    expect(insideMediaRoot(c)).toBe(true);
  });

  it("runs the package's own release unless given a build", () => {
    const repository = "ghcr.io/radiosilence/seanced";
    expect(SeancedConfSchema.parse(base).image).toEqual({ repository, tag: `v${APP_VERSION}` });
    expect(SeancedConfSchema.parse({ ...base, image: { tag: "abc123" } }).image).toEqual({ repository, tag: "abc123" });
    expect(() => SeancedConfSchema.parse({ ...base, image: { tag: "" } })).toThrow();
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

  it("passes on only the network limits that are set, zero included", () => {
    expect(networkEnv(SeancedConfSchema.parse(base))).toEqual([]);
    expect(
      networkEnv(SeancedConfSchema.parse({ ...base, network: { maxChildren: 0, peerMaxJobs: 2 } })),
    ).toEqual([
      { name: "MAX_CHILDREN", value: "0" },
      { name: "PEER_MAX_JOBS", value: "2" },
    ]);
  });

  it("refuses a network limit the service would not start with", () => {
    for (const network of [{ maxChildren: -1 }, { maxChildren: 1.5 }, { maxChild: 10 }]) {
      expect(() => SeancedConfSchema.parse({ ...base, network })).toThrow();
    }
  });
});
