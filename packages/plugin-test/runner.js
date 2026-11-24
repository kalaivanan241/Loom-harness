// @loom/plugin-test/runner: a test bundle's default export (the builder
// adds it). Its setup hands each test to the harness, which runs them one
// by one with `t`, whose methods are calls to the harness.
import { definePlugin } from "@loom/plugin-sdk";

function testContext(host, as) {
  return {
    as: (user, roles = ["All"]) => testContext(host, { user, roles }),
    insert: (doc) => host.insert(as, doc),
    list: (doctype, options) => host.list(doctype, options ?? {}),
    fire: (doctype, event, doc) => host.fire(as, doctype, event, doc),
    request: (method, path, options) => host.request(as, method, path, options ?? {}),
    runJob: (name, payload) => host.runJob(name, payload ?? null),
    callTool: (name, input) => host.callTool(as, name, input ?? {}),
    callService: (key, method, ...args) => host.callService(as, key, method, args),
    advance: (duration) => host.advance(duration),
    secrets: (values) => host.secrets(values),
    settings: (values) => host.settings(values),
    registrations: () => host.registrations(),
    calls: () => host.calls(),
    mockHttp: (hostname, responses) => host.mockHttp(hostname, responses),
    emails: () => host.emails(),
    notifications: () => host.notifications(),
    httpRequests: () => host.httpRequests(),
    mockLlm: (replies) => host.mockLlm(replies),
    llmRequests: () => host.llmRequests(),
    hmacSha256: (key, text) => host.hmacSha256(key, text),
  };
}

export default definePlugin({
  setup(ctx) {
    for (const test of globalThis.__loomTests ?? []) {
      ctx.test.case(test.name, async () => {
        await test.body(testContext(ctx.t, { user: "Administrator", roles: ["Administrator", "All"] }));
      });
    }
  },
});
