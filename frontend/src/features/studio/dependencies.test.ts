import { describe, expect, it } from "vitest";
import lockText from "../../../package-lock.json?raw";
import pkgText from "../../../package.json?raw";

const lock = JSON.parse(lockText) as { packages: Record<string, { version: string }> };

/** "3.5.0" → [3, 5, 0]. */
const parts = (v: string) => v.split(".").map(Number);
const atLeast = (v: string, min: string) => {
  const [a, b] = [parts(v), parts(min)];
  for (let i = 0; i < 3; i++) if (a[i] !== b[i]) return a[i]! > b[i]!;
  return true;
};

describe("Monaco's DOMPurify", () => {
  // monaco-editor 0.57 pins dompurify 3.4.15, which has advisories
  // (GHSA-p98j-92pf-mc4p and others); package.json's override lifts it.
  it("is the patched version, with no older copy nested under Monaco", () => {
    expect(lock.packages["node_modules/monaco-editor/node_modules/dompurify"]).toBeUndefined();
    const version = lock.packages["node_modules/dompurify"]!.version;
    expect(atLeast(version, "3.5.0"), version).toBe(true);
    const pkg = JSON.parse(pkgText) as { overrides: Record<string, Record<string, string>> };
    expect(pkg.overrides["monaco-editor"]!.dompurify).toBe("^3.5.0");
  });
});
