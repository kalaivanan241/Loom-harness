/** Monaco, loaded only on Studio's workbench: the plugin's TypeScript checked
 * against the SDK and the site's DocTypes, plugin.json against its schema,
 * build errors as markers, and a diff against the installed version. */
import { useEffect, useRef } from "react";
import * as monaco from "monaco-editor/editor/editor.api";
import "monaco-editor/languages/definitions/typescript/register";
import "monaco-editor/languages/definitions/javascript/register";
import "monaco-editor/languages/definitions/markdown/register";
import * as typescript from "monaco-editor/languages/features/typescript/register";
import * as json from "monaco-editor/languages/features/json/register";
import EditorWorker from "monaco-editor/editor/editor.worker?worker";
import TsWorker from "monaco-editor/languages/features/typescript/ts.worker?worker";
import JsonWorker from "monaco-editor/languages/features/json/json.worker?worker";
import type { BuildError, EditorTypes } from "./api";

self.MonacoEnvironment = {
  getWorker(_id: string, label: string) {
    if (label === "json") return new JsonWorker();
    if (label === "typescript" || label === "javascript") return new TsWorker();
    return new EditorWorker();
  },
};

typescript.typescriptDefaults.setCompilerOptions({
  target: typescript.ScriptTarget.ES2020,
  module: typescript.ModuleKind.ESNext,
  moduleResolution: typescript.ModuleResolutionKind.NodeJs,
  strict: true,
  noEmit: true,
  allowNonTsExtensions: true,
  lib: ["es2022"],
});

let libs: monaco.IDisposable[] = [];

/** The SDK, the test library and this session's site, as the build sees them. */
function loadTypes(types: EditorTypes) {
  for (const l of libs) l.dispose();
  libs = [
    typescript.typescriptDefaults.addExtraLib(types.sdk, "file:///node_modules/@loom/plugin-sdk/index.d.ts"),
    typescript.typescriptDefaults.addExtraLib(types.test, "file:///node_modules/@loom/plugin-test/index.d.ts"),
    typescript.typescriptDefaults.addExtraLib(types.site, "file:///loom-site.d.ts"),
  ];
  json.jsonDefaults.setDiagnosticsOptions({
    validate: true,
    schemas: [{ uri: "loom://plugin.schema.json", fileMatch: ["file:///plugin.json"], schema: types.manifest_schema }],
  });
}

function language(path: string) {
  if (path.endsWith(".ts") || path.endsWith(".tsx")) return "typescript";
  if (path.endsWith(".js") || path.endsWith(".mjs")) return "javascript";
  if (path.endsWith(".json")) return "json";
  if (path.endsWith(".md")) return "markdown";
  return "plaintext";
}

function model(path: string, value: string, suffix = "") {
  const uri = monaco.Uri.parse(`file:///${suffix}${path}`);
  const existing = monaco.editor.getModel(uri);
  if (existing) {
    if (existing.getValue() !== value) existing.setValue(value);
    return existing;
  }
  return monaco.editor.createModel(value, language(path), uri);
}

const options: monaco.editor.IStandaloneEditorConstructionOptions = {
  automaticLayout: true,
  minimap: { enabled: false },
  fontSize: 13,
  scrollBeyondLastLine: false,
  tabSize: 2,
};

export interface CodeEditorProps {
  path: string;
  value: string;
  types: EditorTypes | undefined;
  errors: BuildError[];
  onChange: (value: string) => void;
  onSave: () => void;
  /** Show a diff against this instead (the installed version). */
  original?: string | null;
}

export default function CodeEditor({ path, value, types, errors, onChange, onSave, original }: CodeEditorProps) {
  const host = useRef<HTMLDivElement>(null);
  const editor = useRef<monaco.editor.IStandaloneCodeEditor | null>(null);
  const diff = useRef<monaco.editor.IStandaloneDiffEditor | null>(null);
  const callbacks = useRef({ onChange, onSave });
  callbacks.current = { onChange, onSave };
  const diffing = original !== undefined && original !== null;

  useEffect(() => {
    if (types) loadTypes(types);
  }, [types]);

  // Follow the desk's light or dark mode (the root's `dark` class).
  useEffect(() => {
    const root = document.documentElement;
    const apply = () => monaco.editor.setTheme(root.classList.contains("dark") ? "vs-dark" : "vs");
    apply();
    const watch = new MutationObserver(apply);
    watch.observe(root, { attributes: true, attributeFilter: ["class"] });
    return () => watch.disconnect();
  }, []);

  // One editor (or diff editor) for the component's life; models per file.
  useEffect(() => {
    if (!host.current) return;
    if (diffing) {
      const d = monaco.editor.createDiffEditor(host.current, { ...options, readOnly: false, originalEditable: false });
      diff.current = d;
      return () => {
        d.dispose();
        diff.current = null;
      };
    }
    const e = monaco.editor.create(host.current, options);
    editor.current = e;
    const changes = e.onDidChangeModelContent(() => callbacks.current.onChange(e.getValue()));
    e.addCommand(monaco.KeyMod.CtrlCmd | monaco.KeyCode.KeyS, () => callbacks.current.onSave());
    return () => {
      changes.dispose();
      e.dispose();
      editor.current = null;
    };
  }, [diffing]);

  useEffect(() => {
    if (editor.current) {
      const m = model(path, value);
      if (editor.current.getModel() !== m) editor.current.setModel(m);
      else if (m.getValue() !== value) m.setValue(value);
    }
    if (diff.current) {
      const modified = model(path, value);
      diff.current.setModel({ original: model(path, original ?? "", "installed/"), modified });
      const e = diff.current.getModifiedEditor();
      const changes = e.onDidChangeModelContent(() => callbacks.current.onChange(e.getValue()));
      return () => changes.dispose();
    }
  }, [path, value, original]);

  // The last build's errors in this file.
  useEffect(() => {
    const m = monaco.editor.getModel(monaco.Uri.parse(`file:///${path}`));
    if (!m) return;
    monaco.editor.setModelMarkers(
      m,
      "loom-build",
      errors
        .filter((e) => e.file === path && e.line)
        .map((e) => ({
          severity: monaco.MarkerSeverity.Error,
          message: `${e.code}: ${e.message}`,
          startLineNumber: e.line!,
          startColumn: e.col ?? 1,
          endLineNumber: e.line!,
          endColumn: (e.col ?? 1) + 1,
        })),
    );
  }, [errors, path, value]);

  return <div ref={host} className="h-full min-h-0 w-full" data-testid="code-editor" />;
}
