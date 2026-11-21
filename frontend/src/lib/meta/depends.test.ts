import { describe, expect, it } from "vitest";
import { evaluateCondition } from "./depends";

describe("evaluateCondition", () => {
  const doc = { status: "Open", qty: 5, active: true, notes: "", tags: ["a"], zero: "0" };

  it("handles bare field names", () => {
    expect(evaluateCondition("active", doc)).toBe(true);
    expect(evaluateCondition("notes", doc)).toBe(false);
    expect(evaluateCondition("zero", doc)).toBe(false);
    expect(evaluateCondition("missing", doc)).toBe(false);
  });

  it("handles comparisons and boolean logic", () => {
    expect(evaluateCondition('eval:doc.status == "Open"', doc)).toBe(true);
    expect(evaluateCondition("eval:doc.status != 'Open'", doc)).toBe(false);
    expect(evaluateCondition("eval:doc.qty > 3 && doc.active", doc)).toBe(true);
    expect(evaluateCondition("eval:doc.qty >= 10 || !doc.notes", doc)).toBe(true);
    expect(evaluateCondition("eval:(doc.qty < 3)", doc)).toBe(false);
    expect(evaluateCondition('eval:["Open","Draft"].includes(doc.status)', doc)).toBe(true);
  });

  it("never runs code", () => {
    (globalThis as Record<string, unknown>).__pwned = false;
    for (const evil of [
      "eval:(globalThis.__pwned = true)",
      "eval:fetch('/api/x')",
      "eval:doc.constructor.constructor('return 1')()",
      "eval:alert(1)",
    ]) {
      expect(evaluateCondition(evil, doc)).toBe(false);
    }
    expect((globalThis as Record<string, unknown>).__pwned).toBe(false);
  });

  it("is false for empty or malformed expressions", () => {
    expect(evaluateCondition("", doc)).toBe(false);
    expect(evaluateCondition(null, doc)).toBe(false);
    expect(evaluateCondition('eval:doc.status == "Open', doc)).toBe(false);
  });
});
