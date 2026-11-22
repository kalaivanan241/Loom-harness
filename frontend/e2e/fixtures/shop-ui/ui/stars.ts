import type { UiModule } from "@loom/plugin-sdk";
import { mounted } from "./lib/live";

type Props = { value: unknown; readOnly: boolean; onChange(value: number): void };

/** A 1-5 rating, stored in the field (an Int). */
export const mount: UiModule<Props>["mount"] = (el, first) => {
  const gone = mounted();
  let props = first;
  const group = document.createElement("div");
  group.setAttribute("role", "group");
  group.setAttribute("aria-label", "Rating");
  group.style.cssText = "display: flex; gap: 2px";
  const stars = [1, 2, 3, 4, 5].map((n) => {
    const b = document.createElement("button");
    b.type = "button";
    b.textContent = "★";
    b.setAttribute("aria-label", `${n} star${n > 1 ? "s" : ""}`);
    b.style.cssText = "font-size: 20px; background: none; border: 0; cursor: pointer; padding: 0 2px";
    b.onclick = () => !props.readOnly && props.onChange(n);
    group.append(b);
    return b;
  });
  const paint = () => {
    const v = Number(props.value ?? 0);
    stars.forEach((b, i) => {
      b.style.color = i < v ? "var(--primary)" : "var(--muted-foreground)";
      b.setAttribute("aria-pressed", String(i < v));
      b.disabled = props.readOnly;
    });
  };
  paint();
  el.append(group);
  return {
    update(next) {
      props = next;
      paint();
    },
    unmount() {
      group.remove();
      gone();
    },
  };
};
