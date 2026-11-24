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
//    widgets) and top-level ui/*.ts(x) (slots and field types) are
//    type-checked against the DOM and bundled for the browser, with
//    @loom/plugin-ui and the UI kit below; ui/*.css that imports Tailwind
//    is compiled (scanning ui/ for classes); other files are copied.
//
// The UI kit comes with the builder, pinned: React, react-dom and what
// shadcn components use (class-variance-authority, clsx, tailwind-merge,
// radix-ui, lucide-react). Other packages need the site's allowlist.
//
// With --json the result is one line on stdout:
//   { "ok": bool, "errors": [{ file, line, col, code, message }], "outputs": [...] }

import { copyFileSync, existsSync, mkdirSync, readFileSync, readdirSync, realpathSync, rmSync, statSync, writeFileSync } from "node:fs";
import { spawnSync } from "node:child_process";
import { builtinModules } from "node:module";
import { dirname, join, relative, resolve, sep } from "node:path";
import { fileURLToPath } from "node:url";

import { build } from "esbuild";
import ts from "typescript";

const here = dirname(fileURLToPath(import.meta.url));
const packages = process.env.LOOM_PACKAGES_DIR ?? resolve(here, "..");
const SDK_TYPES = join(packages, "plugin-sdk", "index.d.ts");
const TEST_TYPES = join(packages, "plugin-test", "index.d.ts");
const UI_TYPES = join(packages, "plugin-ui", "index.d.ts");
const UI_LIB = join(packages, "plugin-ui", "index.js");
const KIT_MODULES = join(here, "node_modules");
const UI_KIT = new Set(["react", "react-dom", "class-variance-authority", "clsx", "tailwind-merge", "radix-ui", "lucide-react"]);
const TAILWIND = join(KIT_MODULES, ".bin", "tailwindcss");
const TAILWIND_CSS = join(KIT_MODULES, "tailwindcss", "index.css");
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

/** `path` is `root` or inside it (both real paths). */
function within(path, root) {
  return path === root || path.startsWith(root.endsWith(sep) ? root : root + sep);
}

function real(path) {
  try {
    return realpathSync(path);
  } catch {
    return resolve(path);
  }
}

/**
 * Only the language and allowed pure-JS packages get into a bundle, and
 * the build reads no file outside the plugin, the UI kit and the site's
 * allowlist, whatever an import looks like (absolute, `../`, through a
 * package name or a symlink). Plugin Studio builds code a model wrote on
 * the server, next to the site's config and keys.
 */
function sandbox(dir, deps, ui = false) {
  const roots = [real(dir), real(dirname(UI_LIB)), ...(ui ? [real(KIT_MODULES)] : []), ...(deps ? [real(join(deps, "node_modules"))] : [])];
  return {
    name: "loom-sandbox",
    setup(b) {
      b.onLoad({ filter: /.*/ }, (a) => {
        if (a.namespace !== "file" || roots.some((r) => within(real(a.path), r))) return undefined;
        return { errors: [{ text: `${a.path} is outside the plugin: a build reads only the plugin's own files, the UI kit and the site's allowed packages` }] };
      });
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
        // The kit itself, and what the kit imports in turn.
        if (ui && (UI_KIT.has(name) || a.importer.startsWith(KIT_MODULES))) return undefined;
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
      plugins: [sandbox(dir, deps)],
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

/**
 * Why a Tailwind stylesheet can't be compiled, if it can't: `@plugin` and
 * `@config` run JavaScript in the builder, `@source` scans other files, and
 * `@import` may only bring in Tailwind or the plugin's own stylesheets.
 */
function cssDirectiveError(text, css, uiDir) {
  const code = text.replace(/\/\*[\s\S]*?\*\//g, "");
  const directive = code.match(/@(plugin|config|source)\b/);
  if (directive) return `@${directive[1]} isn't allowed in a plugin's stylesheet (Loom sets Tailwind up)`;
  for (const m of code.matchAll(/@import\s+(?:url\()?\s*["']([^"']+)["']/g)) {
    const target = m[1];
    if (target === "tailwindcss" || target.startsWith("tailwindcss/")) continue;
    if (/^[a-z]+:|^\/\//i.test(target) || !within(resolve(dirname(css), target), uiDir)) {
      return `@import "${target}" is outside the plugin's ui/ folder`;
    }
  }
  return null;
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
      const script = resolve(dirname(page), src);
      if (!within(script, uiDir)) {
        errors.push({ file: relative(dir, page), line: null, col: null, code: "OUTSIDE", message: `${src} is outside the plugin's ui/ folder` });
        return tag;
      }
      entries.add(script);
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
      paths: {
        "@loom/plugin-ui": [UI_TYPES],
        "@loom/plugin-sdk": [SDK_TYPES],
        // The UI kit, then the site's allowlist.
        "*": [join(KIT_MODULES, "@types", "*"), join(KIT_MODULES, "*"), ...(deps ? [join(deps, "node_modules", "@types", "*"), join(deps, "node_modules", "*")] : [])],
      },
      typeRoots: [join(KIT_MODULES, "@types"), ...(deps ? [join(deps, "node_modules", "@types")] : [])],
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
      define: { "process.env.NODE_ENV": '"production"' },
      minify: true,
      nodePaths: [KIT_MODULES, ...(deps ? [join(deps, "node_modules")] : [])],
      legalComments: "inline",
      logLevel: "silent",
      plugins: [sandbox(dir, deps, true)],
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
  // Stylesheets that use Tailwind: compiled, with ui/ scanned for classes.
  const tailwind = new Set();
  for (const css of files(uiDir, (n) => n.endsWith(".css"))) {
    const text = readFileSync(css, "utf8");
    if (!/@import\s+["']tailwindcss["']/.test(text)) continue;
    const refused = cssDirectiveError(text, css, uiDir);
    if (refused) return { errors: [{ file: relative(dir, css), line: null, col: null, code: "TAILWIND", message: refused }], outputs: [] };
    const input = join(dir, "dist", ".tailwind", relative(uiDir, css));
    mkdirSync(dirname(input), { recursive: true });
    writeFileSync(
      input,
      `@source ${JSON.stringify(uiDir)};\n` + text.replace(/@import\s+["']tailwindcss["']/, `@import ${JSON.stringify(TAILWIND_CSS)}`),
    );
    const output = join(out, relative(uiDir, css));
    const run = spawnSync(TAILWIND, ["-i", input, "-o", output, "--minify"], { cwd: uiDir, encoding: "utf8" });
    rmSync(join(dir, "dist", ".tailwind"), { recursive: true, force: true });
    if (run.status !== 0) {
      return { errors: [{ file: relative(dir, css), line: null, col: null, code: "TAILWIND", message: (run.stderr || run.error?.message || "tailwind failed").trim() }], outputs: [] };
    }
    tailwind.add(css);
  }
  for (const f of files(uiDir, () => true)) {
    const rel = relative(uiDir, f);
    if (tailwind.has(f)) continue;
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
  const code = ok ? 0 : 1;
  if (json) {
    // Exit once the report is written: a pipe takes it in pieces, and
    // exiting at once would cut a long report short.
    process.stdout.write(JSON.stringify({ ok, errors, outputs: ok ? outputs : [] }) + "\n", () => process.exit(code));
    return;
  }
  if (ok) {
    for (const o of outputs) console.log(`built ${o}`);
  } else {
    for (const e of errors) {
      const at = e.file ? `${e.file}${e.line ? `:${e.line}:${e.col}` : ""}: ` : "";
      console.error(`${at}${e.code} ${e.message}`);
    }
  }
  process.exit(code);
}

main();
