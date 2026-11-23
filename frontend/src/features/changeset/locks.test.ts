import { describe, expect, it } from "vitest";
import { lockNotices } from "./locks";

describe("lockNotices", () => {
  it("finds the lines that say which tables an apply locks", () => {
    const diff = [
      "Upgrade Overdue reminders from 0.1.0 to 0.2.0",
      "  Existing data: nothing to move",
      "  While this applies, reads and writes to OVERDUE Reminder wait: their columns change",
      "  While this applies, writes to Sales Invoice are paused while existing data is checked; reads go on",
      "  Permissions:",
    ].join("\n");
    expect(lockNotices(diff)).toEqual([
      "While this applies, reads and writes to OVERDUE Reminder wait: their columns change",
      "While this applies, writes to Sales Invoice are paused while existing data is checked; reads go on",
    ]);
    expect(lockNotices("Install X 1.0.0\n  Permissions:")).toEqual([]);
  });
});
