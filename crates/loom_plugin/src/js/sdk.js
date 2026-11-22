// The runtime side of `@loom/plugin-sdk`. Bundles may import it instead of
// inlining it; the types live in the npm package.
export function definePlugin(plugin) {
  return plugin;
}
