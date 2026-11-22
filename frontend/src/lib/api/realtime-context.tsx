import { createContext, useContext } from "react";
import type { Realtime } from "./realtime";

/** The desk's one realtime connection (set up by the app layout). */
export const RealtimeContext = createContext<Realtime | null>(null);

export function useRealtime(): Realtime | null {
  return useContext(RealtimeContext);
}
