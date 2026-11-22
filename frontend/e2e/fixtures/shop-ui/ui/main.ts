import { connect } from "@loom/plugin-ui";

const loom = await connect();
const $ = (id: string) => document.getElementById(id)!;
$("who").textContent = `Signed in as ${loom.context.user}`;

async function show() {
  const items = await loom.docs.list("SHOPUI Item", { fields: ["title"], orderBy: "title asc" });
  $("items").replaceChildren(...items.map((i) => Object.assign(document.createElement("li"), { textContent: String(i.title) })));
}
await show();

// Forms can't submit in the sandbox: a button, and the plugin's route.
$("add").addEventListener("click", async () => {
  const input = $("title") as HTMLInputElement;
  await loom.api.post("/items", { title: input.value });
  input.value = "";
  await show();
  loom.toast("Added", { kind: "success" });
});

// Data outside its ui:read permissions is refused.
try {
  await loom.docs.list("DocType");
  $("refused").textContent = "allowed";
} catch (e) {
  $("refused").textContent = `${(e as Error).name}: ${(e as Error).message}`;
}

// The page has no network of its own.
try {
  await fetch("/api/session");
  $("network").textContent = "fetch allowed";
} catch {
  $("network").textContent = "fetch blocked";
}
