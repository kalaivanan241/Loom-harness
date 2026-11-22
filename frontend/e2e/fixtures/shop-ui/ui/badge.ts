import type { UiModule } from "@loom/plugin-sdk";

export const mount: UiModule<{ user: string }>["mount"] = (el) => {
  el.textContent = "Shop UI";
  el.setAttribute("data-testid", "shop-badge");
  el.style.cssText = "font-size: 12px; padding: 2px 8px; border-radius: 999px; background: var(--muted); color: var(--muted-foreground)";
};
