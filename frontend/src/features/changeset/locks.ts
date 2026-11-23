/** The review lines that name the tables a changeset locks while it applies
 * (they start with the server's `LOCKS_REVIEW` marker). */
export const LOCKS_REVIEW = "While this applies";

export function lockNotices(diff: string): string[] {
  return diff
    .split("\n")
    .map((l) => l.trim())
    .filter((l) => l.startsWith(LOCKS_REVIEW));
}
