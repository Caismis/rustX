import init, { PositionEncoding, Workspace, type Diagnostic } from '@astral-sh/ruff-wasm-web';
import wasm from '@astral-sh/ruff-wasm-web/ruff_wasm_bg.wasm?url';

const workspace = init({ module_or_path: wasm }).then(() =>
  Workspace.fromToml('target-version = "py312"\n[lint]\nselect = ["E4", "E7", "E9", "F", "W291"]', PositionEncoding.Utf16),
);

self.onmessage = async ({ data }: MessageEvent<{ id: string; files: Record<string, string> }>) => {
  try {
    const ruff = await workspace;
    const issues = Object.entries(data.files)
      .filter(([name]) => name.endsWith('.py'))
      .flatMap(([name, text]) => ruff.check(text).map((issue: Diagnostic) => ({ ...issue, name })));
    self.postMessage({ id: data.id, issues });
  } catch (error) {
    self.postMessage({ id: data.id, error: String(error) });
  }
};
