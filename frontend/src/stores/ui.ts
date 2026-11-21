import { create } from "zustand";
import { persist } from "zustand/middleware";

/** UI-only state. Server data lives in TanStack Query, never here. */

export type ThemeMode = "light" | "dark" | "system";

interface UiState {
  theme: ThemeMode;
  sidebarCollapsed: boolean;
  commandOpen: boolean;
  assistantOpen: boolean;
  /** The assistant conversation shown in the panel. */
  assistantSession: string | null;
  /** Form routes with unsaved changes, keyed by `doctype/name`. */
  dirty: Record<string, true>;
  setTheme: (theme: ThemeMode) => void;
  toggleSidebar: () => void;
  setCommandOpen: (open: boolean) => void;
  setAssistantOpen: (open: boolean) => void;
  setAssistantSession: (id: string | null) => void;
  setDirty: (key: string, dirty: boolean) => void;
}

export const useUi = create<UiState>()(
  persist(
    (set) => ({
      theme: "system",
      sidebarCollapsed: false,
      commandOpen: false,
      assistantOpen: false,
      assistantSession: null,
      dirty: {},
      setTheme: (theme) => set({ theme }),
      toggleSidebar: () => set((s) => ({ sidebarCollapsed: !s.sidebarCollapsed })),
      setCommandOpen: (commandOpen) => set({ commandOpen }),
      setAssistantOpen: (assistantOpen) => set({ assistantOpen }),
      setAssistantSession: (assistantSession) => set({ assistantSession }),
      setDirty: (key, isDirty) =>
        set((s) => {
          if (isDirty === Boolean(s.dirty[key])) return s;
          const dirty = { ...s.dirty };
          if (isDirty) dirty[key] = true;
          else delete dirty[key];
          return { dirty };
        }),
    }),
    {
      name: "loom-ui",
      partialize: (s) => ({ theme: s.theme, sidebarCollapsed: s.sidebarCollapsed, assistantSession: s.assistantSession }),
    },
  ),
);

/** Apply the theme mode to <html>. */
export function applyThemeMode(mode: ThemeMode) {
  const dark =
    mode === "dark" ||
    (mode === "system" && window.matchMedia?.("(prefers-color-scheme: dark)").matches);
  document.documentElement.classList.toggle("dark", Boolean(dark));
}
