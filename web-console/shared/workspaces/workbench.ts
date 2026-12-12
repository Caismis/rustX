import type { DesktopTarget } from './desktop.ts';
/** Before first submission, tools belong to the selected Host registration. */
export type WorkbenchTarget = DesktopTarget | { workspace_id: string };
export type WorkbenchRequest =
  | { kind: 'files'; path: string; continuation?: string }
  | { kind: 'resolve'; path: string }
  | { kind: 'office'; path: string }
  | { kind: 'preview'; path: string; read: import('../file-preview.ts').FileReadOptions }
  | { kind: 'applications' }
  | { kind: 'open'; path: string; directory: boolean; application: 'files' | 'code' }
  | { kind: 'terminals' }
  | { kind: 'create'; id: string; shell: string }
  | { kind: 'poll'; id: string; cursor: number }
  | { kind: 'input'; id: string; data: string }
  | { kind: 'resize'; id: string; cols: number; rows: number }
  | { kind: 'close'; id: string };
export interface WorkbenchTerminal { id: string; shell: string; exited: boolean }
export interface WorkbenchResult {
  preview?: import('../file-preview.ts').FileBytes;
  /** Host-admitted, normalized workspace-relative file reference. */
  path?: string;
  applications?: import('./desktop.ts').DesktopCatalog;
  entries?: { name: string; directory: boolean; link: boolean }[];
  /** Single-use position bound to this target, path and directory revision. */
  nextDirectoryPage?: string;
  /** Canonical directory resolved by the Host from the admitted target. */
  cwd?: string;
  terminals?: WorkbenchTerminal[];
  shells?: string[];
  output?: string;
  cursor?: number;
  reset?: boolean;
  exited?: boolean;
}
export interface WorkbenchCall { target: WorkbenchTarget; request: WorkbenchRequest }
