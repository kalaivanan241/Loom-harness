// Evaluated in every plugin runtime before the plugin's module. It is called
// once with the host's call functions and defines `globalThis.__loom`, which
// the host uses to run `setup` and to dispatch to registered handlers.
//
// `ctx.<service>.<method>(...args)` becomes one host call. The host decides
// what services exist and checks every call; nothing here is a boundary.
// Calls named in `syncMethods` (registrations, `ctx.has`) return their result
// directly; every other call returns a promise.
(function (hostCall, hostSync, syncMethods) {
  "use strict";

  const sync = new Set(syncMethods);

  const handlers = [];
  let inSetup = false;
  // Who is calling, for a provider's service method: { plugin, user }.
  let caller = null;

  class HostError extends Error {
    constructor(e) {
      super(e.message);
      this.name = e.name;
      if (e.permission !== undefined) this.permission = e.permission;
    }
  }

  // Functions passed to ctx during setup become handler references the
  // host can invoke later.
  function encode(args) {
    return JSON.stringify(args, (_key, value) => {
      if (typeof value !== "function") return value;
      if (!inSetup) {
        throw new TypeError("functions can only be passed to ctx during setup()");
      }
      handlers.push(value);
      return { $handler: handlers.length - 1 };
    });
  }

  function unwrap(text) {
    const reply = JSON.parse(text);
    if ("err" in reply) throw new HostError(reply.err);
    const out = reply.ok;
    if (out !== null && typeof out === "object" && "$disposable" in out) {
      const token = out.$disposable;
      return Object.freeze({ dispose: () => callSync("ctx", "dispose", [token]) });
    }
    return out;
  }

  function callSync(service, method, args) {
    return unwrap(hostSync(service, method, encode(args)));
  }

  function call(service, method, args) {
    let body;
    try {
      body = encode(args);
    } catch (e) {
      return Promise.reject(e);
    }
    return hostCall(service, method, body).then(unwrap);
  }

  function method(service, name) {
    return sync.has(`${service}.${name}`)
      ? (...args) => callSync(service, name, args)
      : (...args) => call(service, name, args);
  }

  function proxy(get) {
    return new Proxy(Object.create(null), {
      get(_target, key) {
        // `then` keeps `await ctx` and `await ctx.docs` from becoming calls.
        if (typeof key !== "string" || key === "then") return undefined;
        return get(key);
      },
      set() {
        return false;
      },
    });
  }

  const services = Object.create(null);
  function service(name) {
    return (services[name] ??= proxy((m) => method(name, m)));
  }

  function freeze(value) {
    if (value !== null && typeof value === "object") {
      Object.values(value).forEach(freeze);
      Object.freeze(value);
    }
    return value;
  }

  async function setup(ns, inputJson) {
    const plugin = ns.default;
    if (plugin === null || typeof plugin !== "object" || typeof plugin.setup !== "function") {
      throw new TypeError("server.js must `export default definePlugin({ setup(ctx) { … } })`");
    }
    const input = JSON.parse(inputJson);
    const settings = input.settings ?? {};
    Object.defineProperty(settings, "get", {
      value: () => JSON.parse(JSON.stringify(settings)),
    });
    const fixed = {
      plugin: freeze(input.plugin),
      settings: freeze(settings),
      // Another plugin's service: every call runs in the provider's runtime.
      use: (key) => service(`svc:${key}`),
    };
    const ctx = proxy((key) => {
      if (key === "caller") return caller;
      if (key in fixed) return fixed[key];
      if (sync.has(`ctx.${key}`)) return (...args) => callSync("ctx", key, args);
      return service(key);
    });
    inSetup = true;
    try {
      const cleanup = await plugin.setup(ctx);
      if (typeof cleanup === "function") callSync("ctx", "cleanup", [cleanup]);
    } finally {
      inSetup = false;
    }
    return handlers.length;
  }

  async function dispatch(id, argsJson, callerJson) {
    const handler = handlers[id];
    if (handler === undefined) throw new TypeError(`no handler ${id}`);
    caller = freeze(JSON.parse(callerJson));
    try {
      const out = await handler(...JSON.parse(argsJson));
      return JSON.stringify(out === undefined ? null : out) ?? "null";
    } finally {
      caller = null;
    }
  }

  Object.defineProperty(globalThis, "__loom", {
    value: Object.freeze({ setup, dispatch, HostError }),
  });
});
