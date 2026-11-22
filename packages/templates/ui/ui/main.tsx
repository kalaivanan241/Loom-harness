import { connect } from "@loom/plugin-ui";
import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { App } from "./app/App";

// Wait for the desk to hand over the bridge (and its theme), then render.
const loom = await connect();
createRoot(document.getElementById("root")!).render(
  <StrictMode>
    <App loom={loom} />
  </StrictMode>,
);
