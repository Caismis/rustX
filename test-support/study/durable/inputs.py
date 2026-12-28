"""Hash source inputs and realized clean inventories across the rebase."""
import json
import re
from run import BASE, DEATH, HISTORY, PLUGINS, git, sha


def digest(value):
    return sha(json.dumps(value, sort_keys=True, separators=(',', ':')).encode())


def inputs(rev, baseline_fixture, records, meta):
    def tree(*paths, ref=rev):
        return sha(git('ls-tree', '-r', ref, '--', *paths))

    selected = {}
    for row in records:
        match = re.fullmatch(r's1-(\d+)-(retention|discovery)-(\w+)-0-(0|rustx-types|rustx-durable)', row['name'])
        if match:
            case, mode, suite, unit = match.groups()
            arm = 'baseline' if suite == BASE else 'combined'
            selected[f'{case}/{mode}/{arm}/{unit}'] = sorted(row['argv'][2:-1])
    settings = {k:meta[k] for k in ['jobs','test_debug','timeout_s','seed','python','java','tlc','host']}
    settings['tools'] = meta['rust'][rev+'-0']
    settings['order'] = [[n,c,m,'baseline' if s==BASE else 'combined',f] for n,c,m,s,f in meta['schedule']]
    settings['test_args'] = ['--exact','--test-threads=1']
    checks = [DEATH+'child.rs', DEATH+'conformance.rs', HISTORY, PLUGINS,
              'tests/scripted/app_server/configuration/automatic_commit.rs', 'tests/scripted/extensions/mod.rs',
              'src/runtime_client/trace_observation.rs','crates/rustx-durable/src/recovery.rs',
              'crates/rustx-durable/src/sqlite/inbox/tests/goal_lifecycle.rs','crates/rustx-types/src/goal_lifecycle.rs',
              'test-support/verify_traces.py','test-support/formal_checks.py','.agents/skills/verify-goal-lifecycle/model']
    manifests = [p for p in git('ls-tree','-r','--name-only',rev,'--','crates').decode().splitlines()
                 if p.endswith('/Cargo.toml')]
    return dict(commit=meta['sources'][rev]['commit'],
                production=tree('src','crates','build.rs'), production_paths=digest(meta['production']),
                checks=tree(*checks), baseline_fixture=tree(*checks[:2],ref=baseline_fixture),
                dependencies=tree('Cargo.lock','Cargo.toml',*manifests,'rust-toolchain.toml','.cargo'),
                selection=digest(selected), execution=digest(settings), schedule=digest(settings['order']),
                lock=meta['sources'][rev]['lock'], witnesses=digest({k:v for k,v in meta['files'].items() if k.endswith('.rs')}),
                inventory=selected)
