import type { ResourceFamily } from '../../../../protocol/app-server/v103';
import type { ExtensionFamily } from './projection';

/** What the native App Server actually lets a client do to one resource family.
 *
 * This is derived from the generated protocol, not from the shape the pages
 * would like to have. At App Server v103 the complete set of source-authoring
 * operations is `SourceMutation`:
 *
 * ```text
 * repair_config   one malformed `rustx.toml` document
 * config          one `ConfigMutation` semantic unit of `rustx.toml`
 * mcp             one complete MCP server definition, by identity
 * agent           one complete named Agent profile document, by identity
 * ```
 *
 * There is no Skill-package or Managed Python source write on the wire at all —
 * not a restricted one, not a differently named one. Workflow files are written
 * only by the dedicated Workflows area, never from Settings. Those families are
 * therefore inventory, diagnostics and root selection only here, and this
 * module is what stops a card from rendering an Edit, Save or Delete.
 *
 * The resulting matrix, with the exact native operation behind each cell:
 *
 * ```text
 * family      inventory  authoring                       root selection unit
 * ---------------------------------------------------------------------------
 * provider    resolved   config/provider                 (not a selection)
 * model       resolved   config/model                    config/root_model
 * mcp         native     mcp                             config/source_tools
 * agent       native     agent                           config/agents
 * skill       native     none                            config/skills
 * workflow    native     none                            config/workflows
 * python      native     none                            config/source_tools
 * native      n/a        config/native_tools   (it is the config)
 * ```
 *
 * `inventory` distinguishes where identities come from: `resolved` means the
 * native resolved `RuntimeLayer` names them, `native` means the native
 * `CapabilityInspection` resource inventory does.
 *
 * Authoring and selection are deliberately two columns, because they are two
 * native mutations with two settlements. Saving an MCP definition never grants
 * it to the root Agent, and granting it never authors a definition. */
export interface ResourceCapability {
  readonly family: ExtensionFamily;
  /** Native names every identity of this family without any client discovery. */
  readonly inventory: 'resolved' | 'native' | 'config';
  /** The native operation that authors a complete definition, or `none` when
   * this protocol has no write for the family at all. A card must not offer
   * Edit, Save or Delete when this is `none`. */
  readonly authoring: 'config' | 'mcp' | 'agent' | 'none';
  /** The `rustx.toml` semantic unit that makes this family available to the
   * root/default Agent, or `none` when the family has no selection concept.
   * It is always an independent mutation from `authoring`. */
  readonly selection: 'source_tools' | 'skills' | 'agents' | 'workflows' | 'none';
  /** Native reports a preparation/runtime status for identities of this family. */
  readonly preparation: boolean;
  /** Native reports per-identity diagnostics for this family. */
  readonly diagnostics: boolean;
}

const capabilities: Readonly<Record<ExtensionFamily, ResourceCapability>> = {
  mcp: { family: 'mcp', inventory: 'native', authoring: 'mcp', selection: 'source_tools', preparation: true, diagnostics: true },
  agent: { family: 'agent', inventory: 'native', authoring: 'agent', selection: 'agents', preparation: false, diagnostics: true },
  skill: { family: 'skill', inventory: 'native', authoring: 'none', selection: 'skills', preparation: false, diagnostics: true },
  workflow: { family: 'workflow', inventory: 'native', authoring: 'none', selection: 'workflows', preparation: true, diagnostics: true },
  managed_python: { family: 'managed_python', inventory: 'native', authoring: 'none', selection: 'source_tools', preparation: true, diagnostics: true },
  native: { family: 'native', inventory: 'config', authoring: 'config', selection: 'none', preparation: false, diagnostics: false },
};

export function resourceCapability(family: ExtensionFamily): ResourceCapability {
  return capabilities[family];
}

/** The native `source_tools` identity of one resource, which is the Tool-source
 * identity native itself uses: a Managed Python package is addressed as
 * `python:<name>`, every other source by its bare identity. */
export function toolSourceId(family: ResourceFamily, name: string): string {
  return family === 'managed_python' ? `python:${name}` : name;
}
