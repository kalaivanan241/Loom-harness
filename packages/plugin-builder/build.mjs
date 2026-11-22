#!/usr/bin/env node
// Type-check and bundle a Loom plugin:
//
//   node build.mjs <plugin dir> [--deps <plugin-deps dir>] [--json]
//
// 1. `tsc --noEmit` over src/ and tests/ against the SDK, the test harness
//    and the site's types (loom-site.d.ts, from `loom plugin types`).
// 2. esbuild bundles src/server.ts into dist/server.js (one ES module,
//    es2022, platform neutral) and tests/*.test.ts into dist/tests.js.
//    Node built-ins are refused, and so is any package that isn't in the
//    admin's allowlist directory (there is no npm install at build time).
//
// 3. ui/ → dist/ui/: the module scripts ui/*.html reference (pages and
//    widgets) and top-level ui/*.ts (slots and field types) are type-checked
//    against the DOM and bundled for the browser, with @loom/plugin-ui;
//    other files are copied as they are.
//
// With --json the result is one line on stdout:
//   { "ok": bool, "errors": [{ file, line, col, code, message }], "outputs": [...] }

import { copyFileSync, existsSync, mkdirSync, readFileSync, readdirSync, rmSync, statSync, writeFileSync } from "node:fs";
import { builtinModules } from "node:module";
import { dirname, join, relative, resolve } from "node:path";
import { fileURLToPath } from "node:url";

import { build } from "esbuild";
import ts from "typescript";

const here = dirname(fileURLToPath(import.meta.url));
const packages = process.env.LOOM_PACKAGES_DIR ?? resolve(here, "..");
const SDK_TYPES = join(packages, "plugin-sdk", "index.d.ts");
const TEST_TYPES = join(packages, "plugin-test", "index.d.ts");
const UI_TYPES = join(packages, "plugin-ui", "index.d.ts");
const UI_LIB = join(packages, "plugin-ui", "index.js");
const VIRTUAL = new Set(["@loom/plugin-sdk", "@loom/plugin-test", "@loom/plugin-test/runner"]);
const BUILTINS = new Set([...builtinModules, ...builtinModules.map((m) => `node:${m}`)]);

function args() {
  const argv = process.argv.slice(2);
  const out = { dir: null, deps: null, json: false };
  for (let i = 0; i < argv.length; i++) {
    if (argv[i] === "--json") out.json = true;
    else if (argv[i] === "--deps") out.deps = resolve(argv[++i]);
    else out.dir = resolve(argv[i]);
  }
  if (!out.dir) {
    console.error("usage: build.mjs <plugin dir> [--deps <dir>] [--json]");
    process.exit(2);
  }
  return out;
}

function files(dir, test) {
  if (!existsSync(dir)) return [];
  return readdirSync(dir).flatMap((name) => {
    const path = join(dir, name);
    if (statSync(path).isDirectory()) return files(path, test);
    return test(name) ? [path] : [];
  });
}

function typecheck(dir, deps) {
  const sources = [
    ...files(join(dir, "src"), (n) => /\.tsx?$/.test(n)),
    ...files(join(dir, "tests"), (n) => /\.tsx?$/.test(n)),
    ...files(join(dir, "migrations"), (n) => /\.tsx?$/.test(n)),
    ...files(dir, (n) => n === "loom-site.d.ts").slice(0, 1),
  ];
  const options = {
    strict: true,
    noEmit: true,
    target: ts.ScriptTarget.ES2022,
    module: ts.ModuleKind.ESNext,
    moduleResolution: ts.ModuleResolutionKind.Bundler,
    // The sandbox has no DOM and no Node: only the language.
    lib: ["lib.es2022.d.ts"],
    types: [],
    skipLibCheck: true,
    allowImportingTsExtensions: true,
    paths: { "@loom/plugin-sdk": [SDK_TYPES], "@loom/plugin-test": [TEST_TYPES] },
    typeRoots: deps ? [join(deps, "node_modules", "@types")] : [],
  };
  const program = ts.createProgram(sources, options);
  return ts.getPreEmitDiagnostics(program).map((d) => {
    const at = d.file && d.start !== undefined ? d.file.getLineAndCharacterOfPosition(d.start) : null;
    return {
      file: d.file ? relative(dir, d.file.fileName) : null,
      line: at ? at.line + 1 : null,
      col: at ? at.character + 1 : null,
      code: `TS${d.code}`,
      message: ts.flattenDiagnosticMessageText(d.messageText, "\n"),
    };
  });
}

/** Only the language and allowed pure-JS packages get into a bundle. */
function sandbox(deps, ui = false) {
  return {
    name: "loom-sandbox",
    setup(b) {
      b.onResolve({ filter: /.*/ }, (a) => {
        if (a.kind === "entry-point") return undefined;
        const p = a.path;
        if (ui && p === "@loom/plugin-ui") return { path: UI_LIB };
        if (ui && VIRTUAL.has(p)) {
          return { errors: [{ text: `"${p}" is for the plugin's server code; a page talks to the desk through @loom/plugin-ui` }] };
        }
        if (VIRTUAL.has(p)) return { path: p, external: true };
        if (BUILTINS.has(p) || p.startsWith("node:")) {
          return { errors: [{ text: `"${p}" is a Node.js module; plugins run in Loom's sandbox, which has none` }] };
        }
        if (p.startsWith(".") || p.startsWith("/")) return undefined;
        const name = p.startsWith("@") ? p.split("/").slice(0, 2).join("/") : p.split("/")[0];
        if (!deps || !existsSync(join(deps, "node_modules", name))) {
          return { errors: [{ text: `package "${name}" isn't in the site's plugin-deps allowlist` }] };
        }
        return undefined;
      });
    },
  };
}

async function bundle(dir, deps, entry, outfile, write = true) {
  try {
    await build({
      ...entry,
      absWorkingDir: dir,
      bundle: true,
      format: "esm",
      platform: "neutral",
      target: "es2022",
      mainFields: ["module", "main"],
      conditions: ["import", "default"],
      nodePaths: deps ? [join(deps, "node_modules")] : [],
      outfile,
      write,
      legalComments: "inline",
      logLevel: "silent",
      plugins: [sandbox(deps)],
    });
    return [];
  } catch (e) {
    return (e.errors ?? [{ text: String(e) }]).map((m) => ({
      file: m.location ? relative(dir, resolve(dir, m.location.file)) : null,
      line: m.location?.line ?? null,
      col: m.location ? m.location.column + 1 : null,
      code: "BUNDLE",
      message: m.text,
    }));
  }
}

function diagnostics(dir, program) {
  return ts.getPreEmitDiagnostics(program).map((d) => {
    const at = d.file && d.start !== undefined ? d.file.getLineAndCharacterOfPosition(d.start) : null;
    return {
      file: d.file ? relative(dir, d.file.fileName) : null,
      line: at ? at.line + 1 : null,
      col: at ? at.character + 1 : null,
      code: `TS${d.code}`,
      message: ts.flattenDiagnosticMessageText(d.messageText, "\n"),
    };
  });
}

const SCRIPT = /<script\b([^>]*)>([\s\S]*?)<\/script>/gi;
const SOURCE = /\.(tsx?|jsx?)$/;

/** ui/ → dist/ui/. Returns errors and the files written. */
async function buildUi(dir, deps) {
  const uiDir = join(dir, "ui");
  const out = join(dir, "dist", "ui");
  if (!existsSync(uiDir)) return { errors: [], outputs: [] };
  const errors = [];
  const entries = new Set();
  const pages = files(uiDir, (n) => n.endsWith(".html"));
  const rewritten = new Map();
  for (const page of pages) {
    const html = readFileSync(page, "utf8").replace(SCRIPT, (tag, attrs, body) => {
      const src = attrs.match(/\bsrc\s*=\s*["']([^"']+)["']/)?.[1];
      if (!src) {
        if (body.trim()) {
          errors.push({ file: relative(dir, page), line: null, col: null, code: "INLINE", message: "inline scripts are blocked by the page's CSP; use <script type=\"module\" src=\"./page.ts\">" });
        }
        return tag;
      }
      if (/^[a-z]+:|^\/\//i.test(src)) {
        errors.push({ file: relative(dir, page), line: null, col: null, code: "REMOTE", message: `${src}: a page loads only its own files` });
        return tag;
      }
      if (!SOURCE.test(src)) return tag;
      entries.add(resolve(dirname(page), src));
      return tag.replace(src, src.replace(SOURCE, ".js"));
    });
    rewritten.set(page, html);
  }
  // Top-level ui/*.ts are modules too (ctx.ui.slot, ctx.ui.fieldType);
  // helpers they share go in subfolders.
  for (const f of files(uiDir, (n) => SOURCE.test(n) && !n.endsWith(".d.ts"))) {
    if (dirname(f) === uiDir) entries.add(f);
  }
  const sources = files(uiDir, (n) => /\.tsx?$/.test(n) && !n.endsWith(".d.ts"));
  if (sources.length > 0) {
    const program = ts.createProgram([...sources, ...files(dir, (n) => n === "loom-site.d.ts").slice(0, 1)], {
      strict: true,
      noEmit: true,
      target: ts.ScriptTarget.ES2022,
      module: ts.ModuleKind.ESNext,
      moduleResolution: ts.ModuleResolutionKind.Bundler,
      lib: ["lib.es2022.d.ts", "lib.dom.d.ts", "lib.dom.iterable.d.ts"],
      types: [],
      jsx: ts.JsxEmit.ReactJSX,
      skipLibCheck: true,
      allowImportingTsExtensions: true,
      paths: { "@loom/plugin-ui": [UI_TYPES], "@loom/plugin-sdk": [SDK_TYPES] },
      typeRoots: deps ? [join(deps, "node_modules", "@types")] : [],
    });
    errors.push(...diagnostics(dir, program));
  }
  for (const e of entries) {
    if (!existsSync(e)) errors.push({ file: relative(dir, e), line: null, col: null, code: "MISSING", message: "a page's script is missing" });
  }
  if (errors.length > 0) return { errors, outputs: [] };

  rmSync(out, { recursive: true, force: true });
  mkdirSync(out, { recursive: true });
  try {
    await build({
      entryPoints: [...entries],
      outbase: uiDir,
      outdir: out,
      absWorkingDir: dir,
      bundle: true,
      format: "esm",
      platform: "browser",
      target: "es2022",
      jsx: "automatic",
      nodePaths: deps ? [join(deps, "node_modules")] : [],
      legalComments: "inline",
      logLevel: "silent",
      plugins: [sandbox(deps, true)],
    });
  } catch (e) {
    return {
      errors: (e.errors ?? [{ text: String(e) }]).map((m) => ({
        file: m.location ? relative(dir, resolve(dir, m.location.file)) : null,
        line: m.location?.line ?? null,
        col: m.location ? m.location.column + 1 : null,
        code: "BUNDLE",
        message: m.text,
      })),
      outputs: [],
    };
  }
  for (const f of files(uiDir, () => true)) {
    const rel = relative(uiDir, f);
    if (SOURCE.test(f) && (entries.has(f) || !f.endsWith(".js"))) continue;
    mkdirSync(dirname(join(out, rel)), { recursive: true });
    if (rewritten.has(f)) writeFileSync(join(out, rel), rewritten.get(f));
    else copyFileSync(f, join(out, rel));
  }
  return { errors: [], outputs: files(out, () => true).map((f) => relative(dir, f)) };
}

async function main() {
  const { dir, deps, json } = args();
  const server = ["ts", "js"].map((e) => join(dir, "src", `server.${e}`)).find(existsSync);
  let errors = [{ file: "src/server.ts", line: null, col: null, code: "MISSING", message: "src/server.ts is missing" }];
  const outputs = [];
  if (server) {
    const typeErrors = typecheck(dir, deps);
    // Bundle either way: the sandbox explains a refused import better than
    // TypeScript's "cannot find module". Only write when it all passed.
    const bundleErrors = await bundle(dir, deps, { entryPoints: [server] }, join(dir, "dist", "server.js"), typeErrors.length === 0);
    const refused = bundleErrors.map((e) => (e.message.match(/^"([^"]+)" is a Node|^package "([^"]+)"/) ?? []).slice(1).find(Boolean)).filter(Boolean);
    errors = [
      ...typeErrors.filter((e) => !(e.code === "TS2307" && refused.some((m) => e.message.includes(`'${m}'`)))),
      ...bundleErrors,
    ];
    outputs.push("dist/server.js");
    // migrations/<version>.ts → dist/migrations/<version>.js, whose setup
    // hands up() and down() to the host.
    const migrations = files(join(dir, "migrations"), (n) => /^\d+\.\d+\.\d+.*\.[tj]s$/.test(n)).sort();
    for (const m of migrations) {
      if (errors.length > 0) break;
      const version = m.split("/").pop().replace(/\.[tj]s$/, "");
      const contents = [
        `import * as m from ${JSON.stringify("./" + relative(dir, m))};`,
        "export default { setup(ctx) {",
        `  if (typeof m.up !== "function") throw new Error("migrations/${version} must export up(ctx)");`,
        "  ctx.migration.steps(() => m.up(ctx), typeof m.down === \"function\" ? () => m.down(ctx) : undefined);",
        "} };",
      ].join("\n");
      const out = `dist/migrations/${version}.js`;
      errors = await bundle(dir, deps, { stdin: { contents, resolveDir: dir, loader: "ts", sourcefile: version } }, join(dir, out));
      outputs.push(out);
    }
    const tests = files(join(dir, "tests"), (n) => /\.test\.[tj]s$/.test(n)).sort();
    if (errors.length === 0 && tests.length > 0) {
      // The runner (provided by Loom) is the bundle's default export: it
      // hands every test to the harness.
      const contents = [
        ...tests.map((t) => `import ${JSON.stringify("./" + relative(dir, t))};`),
        'export { default } from "@loom/plugin-test/runner";',
      ].join("\n");
      errors = await bundle(dir, deps, { stdin: { contents, resolveDir: dir, loader: "ts", sourcefile: "tests" } }, join(dir, "dist", "tests.js"));
      outputs.push("dist/tests.js");
    }
    if (errors.length === 0) {
      const ui = await buildUi(dir, deps);
      errors = ui.errors;
      outputs.push(...ui.outputs);
    }
  }
  const ok = errors.length === 0;
  if (json) {
    process.stdout.write(JSON.stringify({ ok, errors, outputs: ok ? outputs : [] }) + "\n");
  } else if (ok) {
    for (const o of outputs) console.log(`built ${o}`);
  } else {
    for (const e of errors) {
      const at = e.file ? `${e.file}${e.line ? `:${e.line}:${e.col}` : ""}: ` : "";
      console.error(`${at}${e.code} ${e.message}`);
    }
  }
  process.exit(ok ? 0 : 1);
}

main();
