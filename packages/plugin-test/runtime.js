// @loom/plugin-test at runtime: describe, it and expect. Loom provides
// this module to test bundles; the runner (runner.js) hands every test
// registered here to the harness.

const tests = (globalThis.__loomTests ??= []);
const scope = [];

export function describe(name, body) {
  scope.push(name);
  try {
    body();
  } finally {
    scope.pop();
  }
}

export function it(name, body) {
  tests.push({ name: [...scope, name].join(" › "), body });
}

class AssertionError extends Error {
  constructor(message) {
    super(message);
    this.name = "AssertionError";
  }
}

function show(v) {
  if (v === undefined) return "undefined";
  try {
    return JSON.stringify(v);
  } catch {
    return String(v);
  }
}

function equal(a, b) {
  if (Object.is(a, b)) return true;
  if (typeof a !== "object" || typeof b !== "object" || a === null || b === null) return false;
  if (Array.isArray(a) !== Array.isArray(b)) return false;
  const ka = Object.keys(a);
  const kb = Object.keys(b);
  return ka.length === kb.length && ka.every((k) => equal(a[k], b[k]));
}

function matches(actual, expected) {
  if (typeof expected !== "object" || expected === null || Array.isArray(expected)) {
    return equal(actual, expected);
  }
  return typeof actual === "object" && actual !== null &&
    Object.keys(expected).every((k) => matches(actual[k], expected[k]));
}

function threw(e, text) {
  return text === undefined || String(e?.message ?? e).includes(text);
}

function expectation(actual, negated) {
  const check = (ok, message) => {
    if (ok === negated) throw new AssertionError(negated ? `expected not: ${message}` : message);
  };
  return {
    toBe: (e) => check(Object.is(actual, e), `expected ${show(actual)} to be ${show(e)}`),
    toEqual: (e) => check(equal(actual, e), `expected ${show(actual)} to equal ${show(e)}`),
    toMatchObject: (e) => check(matches(actual, e), `expected ${show(actual)} to match ${show(e)}`),
    toBeNull: () => check(actual === null, `expected ${show(actual)} to be null`),
    toBeTruthy: () => check(Boolean(actual), `expected ${show(actual)} to be truthy`),
    toBeFalsy: () => check(!actual, `expected ${show(actual)} to be falsy`),
    toContain: (item) =>
      check(
        typeof actual === "string" ? actual.includes(item) : Array.isArray(actual) && actual.some((x) => equal(x, item)),
        `expected ${show(actual)} to contain ${show(item)}`,
      ),
    toBeGreaterThan: (n) => check(actual > n, `expected ${show(actual)} to be greater than ${n}`),
    toThrow: (text) => {
      let error = null;
      try {
        actual();
      } catch (e) {
        error = e;
      }
      check(error !== null && threw(error, text), error ? `expected an error with "${text}", got "${error.message}"` : "expected it to throw");
    },
    get not() {
      return expectation(actual, !negated);
    },
    get rejects() {
      return {
        toThrow: async (text) => {
          let error = null;
          try {
            await actual;
          } catch (e) {
            error = e;
          }
          check(
            error !== null && threw(error, text),
            error ? `expected a rejection with "${text}", got "${error.message}"` : "expected the promise to reject; it resolved",
          );
        },
      };
    },
  };
}

export function expect(actual) {
  return expectation(actual, false);
}
