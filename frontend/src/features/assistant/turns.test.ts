import { describe, expect, it } from "vitest";
import type { StoredMessage } from "@/lib/api/assistant";
import { applyEvent, buildTurns, dayLabel, period } from "./turns";

const conversation: StoredMessage[] = [
  { role: "user", content: [{ type: "text", text: "Track my gym" }], created: "2026-11-24T09:00:00" },
  {
    role: "assistant",
    content: [
      { type: "text", text: "Let me look." },
      { type: "tool_use", id: "a", name: "list_doctypes", input: {} },
      { type: "tool_use", id: "b", name: "propose_doctype", input: { doctype: { name: "Gym Member" } } },
    ],
  },
  {
    role: "user",
    content: [
      { type: "tool_result", tool_use_id: "a", content: "[]" },
      { type: "tool_result", tool_use_id: "b", content: '{"changeset":"CS-00001","diff":"+"}' },
    ],
  },
  { role: "assistant", content: [{ type: "tool_use", id: "c", name: "validate_changeset", input: {} }] },
  { role: "user", content: [{ type: "tool_result", tool_use_id: "c", content: '{"changeset": "CS-00001"}', is_error: true }] },
  { role: "assistant", content: [{ type: "text", text: "Ready for review." }] },
  { role: "user", content: [{ type: "text", text: "Add a phone field" }], created: "2026-11-24T09:05:00" },
  { role: "assistant", content: [{ type: "tool_use", id: "d", name: "propose_field_change", input: { doctype: "Gym Member" } }] },
  { role: "user", content: [{ type: "tool_result", tool_use_id: "d", content: '{"changeset":"CS-00002"}' }] },
];

describe("buildTurns", () => {
  it("groups each request with the steps, text and changesets of its reply", () => {
    const turns = buildTurns(conversation);
    expect(turns).toHaveLength(2);
    expect(turns[0]).toEqual({
      ask: { text: "Track my gym", created: "2026-11-24T09:00:00" },
      parts: [
        { kind: "text", text: "Let me look." },
        {
          kind: "steps",
          steps: [
            { id: "a", name: "list_doctypes", summary: undefined, ok: true },
            { id: "b", name: "propose_doctype", summary: "Gym Member", ok: true },
            { id: "c", name: "validate_changeset", summary: undefined, ok: false },
          ],
        },
        { kind: "text", text: "Ready for review." },
      ],
      changesets: ["CS-00001"],
    });
    expect(turns[1]!.changesets).toEqual(["CS-00002"]);
    expect(turns[1]!.parts).toEqual([{ kind: "steps", steps: [{ id: "d", name: "propose_field_change", summary: "Gym Member", ok: true }] }]);
  });

  it("draws streamed events the same way as stored messages", () => {
    let live: StoredMessage[] = [{ role: "user", content: [{ type: "text", text: "Track my gym" }] }];
    live = applyEvent(live, { type: "text", delta: "Let " });
    live = applyEvent(live, { type: "text", delta: "me look." });
    live = applyEvent(live, { type: "tool_call", id: "b", name: "propose_doctype", input: { doctype: { name: "Gym Member" } } });
    let [turn] = buildTurns(live);
    expect(turn!.parts[1]).toEqual({ kind: "steps", steps: [{ id: "b", name: "propose_doctype", summary: "Gym Member" }] });
    live = applyEvent(live, { type: "tool_result", id: "b", name: "propose_doctype", ok: true, result: { changeset: "CS-00009" } });
    live = applyEvent(live, { type: "done" });
    [turn] = buildTurns(live);
    expect(turn!.parts[0]).toEqual({ kind: "text", text: "Let me look." });
    expect(turn!.parts[1]).toEqual({ kind: "steps", steps: [{ id: "b", name: "propose_doctype", summary: "Gym Member", ok: true }] });
    expect(turn!.changesets).toEqual(["CS-00009"]);
  });
});

describe("dates", () => {
  const now = new Date(2026, 10, 24, 15, 0);
  it("labels days", () => {
    expect(dayLabel(new Date(2026, 10, 24, 1).toISOString(), now)).toBe("Today");
    expect(dayLabel(new Date(2026, 10, 23, 23).toISOString(), now)).toBe("Yesterday");
    expect(dayLabel(undefined, now)).toBeNull();
  });
  it("puts conversations in periods", () => {
    expect(period(new Date(2026, 10, 24, 9).toISOString(), now)).toBe("Today");
    expect(period(new Date(2026, 10, 20).toISOString(), now)).toBe("Previous 7 days");
    expect(period(new Date(2026, 10, 1).toISOString(), now)).toBe("Previous 30 days");
    expect(period(new Date(2025, 1, 1).toISOString(), now)).toBe("Older");
  });
});
