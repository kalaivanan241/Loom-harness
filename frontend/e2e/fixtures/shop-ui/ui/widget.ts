import { connect } from "@loom/plugin-ui";

const loom = await connect();
document.getElementById("count")!.textContent = `${await loom.docs.count("SHOPUI Item")} items`;
