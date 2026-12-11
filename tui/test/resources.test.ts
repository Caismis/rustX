/**
 * The loaded-resources banner and the resource projection behind it.
 *
 * The contract under test is provenance, not layout: every name the banner
 * prints comes from a runtime-published field, a section the runtime said
 * nothing about is absent rather than empty, and a configuration reload is a fact
 * the client folds on its own — not something it infers from a capability
 * revision that did not move.
 */

import assert from "node:assert/strict";
import { describe, it } from "node:test";

import { renderSkills, renderTools } from "../src/commands/presentation.ts";
import type { PluginProvenance } from "../../protocol/app-server/v89.ts";
import { reduce } from "../src/presentation/projection.ts";
import { renderResourceBanner, displayPath } from "../src/ui/components/resources.ts";
import { plainText } from "../src/ui/theme.ts";
import { exact, nextCursor, runtimeCursor, sessionModel } from "./support/fixtures.ts";
import { stateOf } from "./support/render.ts";

const banner = (state: Parameters<typeof renderResourceBanner>[0], workspace?: string) =>
  plainText(renderResourceBanner(state, workspace === undefined ? {} : { workspace }));

describe("loaded resources", () => {
  it("names the context files, Skills, and active Tools the runtime published", () => {
    const state = stateOf({
      resources: { inspection: { main: null, agents: {}, workflows: {}, sources: {}, skills: [], skill_diagnostics: [], definitions: [], resource_diagnostics: [] },
        revision: "3",
        context_files: [
          { path: "/home/dev/AGENTS.md", bytes: 12 },
          { path: "/work/project/AGENTS.md", bytes: 40 },
        ],
        agent_profile: false,
      },
    });
    const rendered = banner(state, "/work/project");

    assert.match(rendered, /^\[Context\]$/m);
    assert.match(rendered, /^ {2}\/home\/dev\/AGENTS\.md, AGENTS\.md$/m);
    assert.match(rendered, /^\[Skills\]$/m);
    assert.match(rendered, /^ {2}review$/m);
    assert.match(rendered, /^\[Tools\]$/m);
    // The active catalog, alphabetically, by the model-facing name.
    assert.match(rendered, /^ {2}Builtin$/m);
    assert.match(rendered, /^ {4}bash$/m);
    assert.match(rendered, /^ {4}search$/m);
  });

  it("shows plugin-qualified names and their published origins in both inspection and the banner", () => {
    const state = stateOf({});
    const plugin: PluginProvenance = { binding: 'cad', reference: {
      name: 'cad', source: {scope: 'workspace', authority: 'client-1', binding: 'cad'},
      release: {kind: 'version', version: '1.2'},
    } };
    const skill = {...state.capabilities.skills![0]!, name: 'cad:check'};
    const tool = {...state.capabilities.tools![0]!, name: 'cad__tools__measure', origin: {mcp: {
      server_id: 'plugin:cad:tools', plugin: {provenance: plugin, raw_server: 'tools', raw_tool: 'measure'},
    }}};
    const published = {...state, capabilities: {...state.capabilities, skills: [skill], tools: [tool]},
      resources: {...state.resources, inspection: {...state.resources.inspection!, skills: [
        {name: skill.name, location: skill.location, source: 'workspace' as const, shadowed: [], plugin},
      ], definitions: []}},
    };
    for (const [body, name] of [[banner(published), skill.name], [renderSkills(published), skill.name], [renderTools(published), tool.name]] as const) {
      assert.ok(body.includes(name));
      assert.match(body, /Plugin cad · cad 1\.2 · workspace\/cad · client-1/);
    }
    assert.ok(banner(published).includes(tool.name));
  });

  it("keeps context files in the runtime's own precedence order", () => {
    const state = stateOf({
      resources: { inspection: { main: null, agents: {}, workflows: {}, sources: {}, skills: [], skill_diagnostics: [], definitions: [], resource_diagnostics: [] },
        revision: "1",
        context_files: [
          { path: "/work/zeta/AGENTS.md", bytes: 1 },
          { path: "/work/alpha/AGENTS.md", bytes: 1 },
        ],
      },
    });
    // Root-most first, exactly as the runtime concatenated them: sorting
    // these would misreport which instruction wins.
    assert.match(banner(state), /zeta\/AGENTS\.md, \/work\/alpha\/AGENTS\.md/);
  });

  it("omits a section the runtime published nothing for", () => {
    const state = stateOf({
      capabilities: { configured_tools: [], revision: "1", tools: [], available_tools: [], skills: [] },
    });
    const rendered = banner(state);

    assert.ok(!rendered.includes("[Context]"), "no project instructions were loaded");
    assert.ok(!rendered.includes("[Skills]"));
    assert.ok(!rendered.includes("[Tools]"));
    assert.equal(rendered, "", "absent native extensions do not invent a section");
  });

  it("reports a frozen agent profile as context", () => {
    const state = stateOf({
      resources: { inspection: { main: null, agents: {}, workflows: {}, sources: {}, skills: [], skill_diagnostics: [], definitions: [], resource_diagnostics: [] }, revision: "2", context_files: [], agent_profile: true },
    });
    assert.match(banner(state), /\[Context\]\n {2}agent profile/);
  });

  it("folds a reload's whole generation from one event", () => {
    const before = stateOf({
      resources: { inspection: { main: null, agents: {}, workflows: {}, sources: {}, skills: [], skill_diagnostics: [], definitions: [], resource_diagnostics: [] }, revision: "1", context_files: [], agent_profile: false },
    });
    const after = reduce(before, {
      cursor: nextCursor(before.cursor),
      event: {
        type: "resource_generation_updated", model_status: { available: true, body_deferred: false },
        model: sessionModel("published-model"), approval_mode: "plan", plugins: { goal: null, todo: null, agent_status: null },
        capabilities: {
          ...before.capabilities,
          revision: exact(BigInt(before.capabilities.revision) + 1n),
          skills: [
            {
              id: "skill-generation",
              version_id: "skill-generation@1",
              name: "generation-skill",
              description: "published together",
              location: ".agents/skills/generation/SKILL.md",
            },
          ],
        },
        resources: { inspection: { main: null, agents: {}, workflows: {}, sources: {}, skills: [], skill_diagnostics: [], definitions: [], resource_diagnostics: [] },
          revision: "2",
          context_files: [{ path: "/work/project/AGENTS.md", bytes: 9 }],
          agent_profile: false,
        },
      },
    });

    // One event, one cursor, both halves. There is no intermediate state in
    // which this client holds the new capability generation beside the
    // resource generation the same reload retired.
    assert.equal(after.resources.revision, "2");
    assert.equal(after.capabilities.revision, exact(BigInt(before.capabilities.revision) + 1n));
    assert.deepEqual(
      (after.capabilities.skills ?? []).map((skill) => skill.name),
      ["generation-skill"],
    );
    assert.match(banner(after, "/work/project"), /\[Context\]\n {2}AGENTS\.md/);
  });

  it("folds a resource-only reload without waiting for a capability revision", () => {
    const before = stateOf({
      resources: { inspection: { main: null, agents: {}, workflows: {}, sources: {}, skills: [], skill_diagnostics: [], definitions: [], resource_diagnostics: [] }, revision: "1", context_files: [], agent_profile: false },
    });
    const after = reduce(before, {
      cursor: nextCursor(before.cursor),
      event: {
        type: "resource_generation_updated", model_status: { available: true, body_deferred: false },
        model: sessionModel("published-model"), approval_mode: "plan", plugins: { goal: null, todo: null, agent_status: null },
        // A reload that only rewrote project instructions repeats the
        // capability view it composed against, unchanged revision and all.
        capabilities: before.capabilities,
        resources: { inspection: { main: null, agents: {}, workflows: {}, sources: {}, skills: [], skill_diagnostics: [], definitions: [], resource_diagnostics: [] },
          revision: "2",
          context_files: [{ path: "/work/project/AGENTS.md", bytes: 9 }],
          agent_profile: false,
        },
      },
    });

    assert.equal(after.resources.revision, "2");
    assert.match(banner(after, "/work/project"), /\[Context\]\n {2}AGENTS\.md/);
    assert.equal(after.capabilities.revision, before.capabilities.revision);
  });
});

describe("resource path display", () => {
  it("prefers the workspace-relative spelling", () => {
    assert.equal(displayPath("/work/project/docs/AGENTS.md", "/work/project"), "docs/AGENTS.md");
  });

  it("leaves a path outside the workspace absolute rather than inventing a base", () => {
    assert.equal(displayPath("/etc/rustx/AGENTS.md", "/work/project"), "/etc/rustx/AGENTS.md");
  });
});


it("CFG275 reload replaces diagnostics with the resource generation and preserves retained state", () => {
  const before = stateOf({ resources: { revision: "1", inspection: { main: null, agents: {}, workflows: {}, sources: { optional: { status: "unprepared" } }, skills: [], skill_diagnostics: [], definitions: [], resource_diagnostics: [] } } });
  const frozen = JSON.stringify(before.resources);
  const next = { main: null, agents: {}, workflows: {}, sources: {}, skills: [], skill_diagnostics: [], definitions: [], resource_diagnostics: [] };
  const after = reduce(before, { cursor: nextCursor(before.cursor), event: { type: "resource_generation_updated", model_status: { available: true, body_deferred: false }, model: sessionModel("published-model"), approval_mode: "plan", plugins: { goal: null, todo: null, agent_status: null }, capabilities: before.capabilities, resources: { revision: "2", inspection: next } } });
  assert.equal(after.resources.revision, "2");
  assert.deepEqual(after.resources.inspection, next);
  assert.equal(JSON.stringify(before.resources), frozen);
});


it('T15 a deferred resource inspection remains visible without inventing an empty effective catalog', () => {
  const state=stateOf();
  state.resources={...state.resources,inspection:null};
  assert.match(banner(state,'/work/project'),/Inspection deferred/);
  assert.match(banner(state,'/work/project'),/observation resources/);
  assert.equal(state.resources.inspection,null);
});
