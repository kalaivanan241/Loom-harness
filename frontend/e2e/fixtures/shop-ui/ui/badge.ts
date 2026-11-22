import type { UiModule } from "@loom/plugin-sdk";
import { mounted } from "./lib/live";

export const mount: UiModule<{ user: string }>["mount"] = (el) => {
  const gone = mounted();
  const badge = document.createElement("span");
  badge.textContent = "Shop UI";
  badge.setAttribute("data-testid", "shop-badge");
  badge.style.cssText = "font-size: 12px; padding: 2px 8px; border-radius: 999px; background: var(--muted); color: var(--muted-foreground)";
  el.append(badge);
  return () => {
    badge.remove();
    gone();
  };
};
