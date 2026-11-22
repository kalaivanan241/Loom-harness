// Evaluated in every plugin runtime before the plugin's module. It is called
// once with the host's call function and defines `globalThis.__loom`, which
// the host uses to run `setup` and to dispatch to registered handlers.
//
// `ctx.<service>.<method>(...args)` becomes one host call. The host decides
// what services exist and checks every call; nothing here is a boundary.
(function (hostCall) {
  "use strict";

  const handlers = [];
  let inSetup = false;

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

  function call(service, method, args) {
    let body;
    try {
      body = encode(args);
    } catch (e) {
      return Promise.reject(e);
    }
    return hostCall(service, method, body).then((text) => {
      const reply = JSON.parse(text);
      if ("err" in reply) throw new HostError(reply.err);
      return reply.ok;
    });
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
    return (services[name] ??= proxy((method) => (...args) => call(name, method, args)));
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
    const fixed = { plugin: freeze(input.plugin), settings: freeze(input.settings) };
    const ctx = proxy((key) => (key in fixed ? fixed[key] : service(key)));
    inSetup = true;
    try {
      await plugin.setup(ctx);
    } finally {
      inSetup = false;
    }
    return handlers.length;
  }

  async function dispatch(id, argsJson) {
    const handler = handlers[id];
    if (handler === undefined) throw new TypeError(`no handler ${id}`);
    const out = await handler(...JSON.parse(argsJson));
    return JSON.stringify(out === undefined ? null : out) ?? "null";
  }

  Object.defineProperty(globalThis, "__loom", {
    value: Object.freeze({ setup, dispatch }),
  });
});
