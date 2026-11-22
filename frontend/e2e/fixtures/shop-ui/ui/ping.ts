import type { UiModule } from "@loom/plugin-sdk";
import { mounted } from "./lib/live";

type Props = { doctype: string; toast(message: string): void };

export const mount: UiModule<Props>["mount"] = (el, props) => {
  const gone = mounted();
  let current = props;
  const button = document.createElement("button");
  button.type = "button";
  button.textContent = "Ping";
  button.style.cssText = "font-size: 13px; padding: 4px 10px; border: 1px solid var(--border); border-radius: var(--radius); background: var(--background); color: var(--foreground)";
  button.onclick = () => current.toast(`pong from ${current.doctype}`);
  el.append(button);
  return {
    update: (next) => (current = next),
    unmount() {
      button.remove();
      gone();
    },
  };
};
