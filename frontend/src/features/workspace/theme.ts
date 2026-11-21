import { useEffect } from "react";
import { useQuery } from "@tanstack/react-query";
import { appKeys } from "@/lib/api/keys";
import { api } from "@/lib/api/resource";
import type { Theme } from "@/lib/api/types";

export const DEFAULT_THEME: Theme = {
  brand_name: "Loom",
  logo_url: "",
  primary_color: "",
  font_family: "",
  radius: "",
};

/** Site branding from `/api/config/theme` (public, also used on Login). */
export function useTheme(): Theme {
  const { data } = useQuery({ queryKey: appKeys.theme, queryFn: api.theme, staleTime: 5 * 60_000 });
  return { ...DEFAULT_THEME, ...(data ?? {}) } as Theme;
}

/** Apply branding as CSS variables on <html>. */
export function useApplyTheme() {
  const theme = useTheme();
  useEffect(() => {
    const root = document.documentElement.style;
    if (theme.primary_color) {
      root.setProperty("--primary", theme.primary_color);
      root.setProperty("--ring", theme.primary_color);
      root.setProperty("--sidebar-primary", theme.primary_color);
    }
    if (theme.font_family) root.setProperty("--brand-font", `"${theme.font_family}"`);
    if (theme.radius) root.setProperty("--radius", theme.radius);
    document.title = theme.brand_name || "Loom";
  }, [theme.primary_color, theme.font_family, theme.radius, theme.brand_name]);
}
