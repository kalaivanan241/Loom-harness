// @loom/plugin-sdk at runtime. Loom provides this module to every plugin
// runtime, so bundles mark it external; the types are in index.d.ts.

/** Declare a plugin: `export default definePlugin({ setup(ctx) { … } })`. */
export function definePlugin(plugin) {
  return plugin;
}

/** What a failed host call throws; `name` says why. */
export const HostError = globalThis.__loom?.HostError ?? Error;
