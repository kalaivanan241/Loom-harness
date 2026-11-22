/** Monaco, loaded only on Studio's workbench: the plugin's TypeScript checked
 * against the SDK and the site's DocTypes, plugin.json against its schema,
 * build errors as markers, and a diff against the installed version. */
import { useEffect, useRef } from "react";
// The whole editor: the API alone has no hover, suggestions, find or
// folding (its contributions), and its languages' grammars load lazily.
import "monaco-editor/editor/editor.main";
import * as monaco from "monaco-editor/editor/editor.api";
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

/** The model for `path`, made with `value`; an existing one is set to
 * `value` only when `replace` (the text changed from outside the editor). */
function model(path: string, value: string, replace: boolean, prefix = "") {
  const uri = monaco.Uri.parse(`file:///${prefix}${path}`);
  const existing = monaco.editor.getModel(uri);
  if (existing) {
    if (replace && existing.getValue() !== value) existing.setValue(value);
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
  /** The file as the server has it. The editor holds the text being
   * typed; it's replaced only when this changes. */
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
  const emitRef = useRef((text: string) => callbacks.current.onChange(text));
  const shown = useRef<{ path: string; original: string | null | undefined } | null>(null);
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
      shown.current = null;
      const modified = d.getModifiedEditor();
      const changes = modified.onDidChangeModelContent(() => emitRef.current(modified.getValue()));
      modified.addCommand(monaco.KeyMod.CtrlCmd | monaco.KeyCode.KeyS, () => callbacks.current.onSave());
      return () => {
        changes.dispose();
        d.dispose();
        diff.current = null;
      };
    }
    const e = monaco.editor.create(host.current, options);
    editor.current = e;
    shown.current = null;
    const changes = e.onDidChangeModelContent(() => emitRef.current(e.getValue()));
    e.addCommand(monaco.KeyMod.CtrlCmd | monaco.KeyCode.KeyS, () => callbacks.current.onSave());
    return () => {
      changes.dispose();
      e.dispose();
      editor.current = null;
    };
  }, [diffing]);

  useEffect(() => {
    // `value` changes only from outside (another file, a save, the agent
    // writing it): keystrokes stay in the model.
    const moved = shown.current?.path !== path || shown.current?.original !== original;
    shown.current = { path, original };
    if (editor.current) {
      const m = model(path, value, true);
      if (editor.current.getModel() !== m) editor.current.setModel(m);
    }
    if (diff.current) {
      const modified = model(path, value, true);
      if (moved) diff.current.setModel({ original: model(path, original ?? "", true, "installed/"), modified });
    }
  }, [path, value, original, diffing]);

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
