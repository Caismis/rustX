"""Content-free measurements for the local App Server workload."""

import collections
import json
import math
import os
from pathlib import Path
import platform
import time


def resources(pid):
    proc = Path('/proc') / str(pid)
    stat = (proc / 'stat').read_text().rsplit(')', 1)[1].split()
    status = dict(line.split(':', 1) for line in (proc / 'status').read_text().splitlines())
    io = dict(line.split(':', 1) for line in (proc / 'io').read_text().splitlines())
    handles = []
    for fd in (proc / 'fd').iterdir():
        try:
            handles.append(os.readlink(fd))
        except FileNotFoundError:
            pass
    return {
        'cpu_ms': (int(stat[11]) + int(stat[12])) * 1000 / os.sysconf('SC_CLK_TCK'),
        'rss_kib': int(status['VmRSS'].split()[0]),
        'peak_kib': int(status['VmHWM'].split()[0]),
        'threads': int(status['Threads']), 'fds': len(handles),
        'sqlite_fds': sum(name.endswith('.sqlite') for name in handles),
        'read_calls': int(io['syscr']), 'write_calls': int(io['syscw']),
        'write_bytes': int(io['write_bytes']),
    }


def environment():
    cpu = Path('/proc/cpuinfo').read_text().split('model name', 1)[-1].splitlines()[0]
    return {'kernel': platform.release(), 'cpu': cpu.partition(':')[-1].strip(),
            'memory_kib': int(Path('/proc/meminfo').read_text().split()[1]),
            'python': platform.python_version()}


def summary(samples):
    ordered = sorted(samples)
    return {'n': len(samples), **{f'p{p}': ordered[math.ceil(p * len(samples) / 100) - 1]
                                 for p in (50, 95) if ordered}}


def distribution(samples):
    return {**summary(samples), 'samples': samples}


class SessionCost:
    def __init__(self, path):
        self.path = path
        self.phase = 'startup'
        self.started = time.monotonic_ns()
        self.calls = []
        self.phases = []
        self.notifications = collections.Counter()
        self.deliveries = collections.Counter()
        self.peak_pending = 0
        self.failures = set()
        self.first_idle = {}
        self.resumes = collections.defaultdict(list)

    def status(self, connection, event, received):
        phase = 'initial_attach' if self.phase == 'initial_subscription' else self.phase
        if phase in ('initial_attach', 'reload') and event['status']['type'] == 'idle':
            key = (connection, event['threadId'], event['runtimeIncarnation'])
            self.first_idle.setdefault((phase, key), received)

    def resumed(self, connection, target, started):
        key = (connection, target['conversation_id'], target['runtime_incarnation'])
        self.resumes[self.phase].append((key, started))

    def status_latency(self):
        result = {}
        for phase, starts in self.resumes.items():
            samples = [(self.first_idle[phase, key] - start) // 1000 for key, start in starts
                       if (phase, key) in self.first_idle and self.first_idle[phase, key] >= start]
            result[phase] = {**distribution(samples), 'missing': len(starts) - len(samples)}
        return result

    def call(self, method, generation, start, sent, received, error):
        row = {'method': method, 'phase': self.phase, 'connection': generation,
               'us': (time.monotonic_ns() - start) // 1000, 'sent': sent, 'received': received}
        if error:
            row['failure'] = (error.get('data') or {}).get('kind', 'rpc_error')
        self.calls.append(row)
        if error and (method, row['failure']) not in self.failures:
            self.failures.add((method, row['failure']))
            self.save()

    def sample(self, phase, pid, diagnostics):
        transport = diagnostics['transport']
        self.phases.append({'phase': phase, 'elapsed_us': (time.monotonic_ns() - self.started) // 1000,
                            'rpcs': len(self.calls), 'notifications': dict(self.notifications),
                            'pending_peak_per_connection': self.peak_pending,
                            'attachments': diagnostics['external_attachments'],
                            'active': diagnostics['active_roots'], 'loaded': diagnostics['loaded'],
                            'connections': transport['websocket_connections'],
                            'delivery_failures': int(transport['delivery_failures']),
                            **resources(pid)})
        self.phase = phase

    def retention(self, path):
        counters = json.loads(path.with_suffix('.counters').read_text())
        rows = json.loads(path.read_text())
        profiles = [row['profile'] for row in rows if row['profile'] is not None]
        counters['sampled'] = len(profiles)
        counters['missing'] = len(rows) - len(profiles)
        counters['replay_records'] = sum(p['counts'].get('replay_records', 0) for p in profiles)
        counters['replay_charged_bytes'] = sum(p['counts'].get('replay_encoded_charge', 0) for p in profiles)
        counters['replay_known_bytes'] = sum(p['known_requested_bytes'] for p in profiles)
        self.phases[-1]['profile'] = counters
        path.with_suffix('.counters').unlink()
        path.unlink()

    def save(self):
        self.path.write_text(json.dumps({'calls': self.calls, 'phases': self.phases,
                                         'resume_to_idle_us': self.status_latency()}) + '\n')


def report(directory):
    data = json.loads((directory / 'session-cost.json').read_text())
    identity = json.loads((directory / 'identity.json').read_text())
    phases = json.loads((directory / 'phases.json').read_text())
    for phase, original in zip(data['phases'], phases, strict=True):
        assert phase['phase'] == original['phase']
        phase['delivered_events'] = original['notifications'].get('session/event', 0)
    rows = collections.defaultdict(list)
    for call in data['calls']:
        if 'failure' not in call:
            rows[(call['phase'], call['method'])].append(call['us'])
    active = []
    for file in sorted(directory.glob('active-*.json'), key=lambda path: int(path.stem.split('-')[1])):
        trials = json.loads(file.read_text())['rows']
        for held in (True, False):
            turns = [turn for trial in trials if trial['held'] == held for turn in trial['turns']]
            if not turns:
                continue
            elapsed = max(t['settled_monotonic_ns'] for t in turns) - min(t['began_monotonic_ns'] for t in turns)
            active.append({'width': trials[0]['width'], 'held': held, 'turns': len(turns),
                           'turns_per_second': round(len(turns) * 1e9 / elapsed, 3),
                           'first_output_us': distribution([t['first_output_us'] for t in turns]),
                           'settled_us': distribution([t['settled_us'] for t in turns]),
                           'retirement_checks': sum(t['retirement_checks'] for t in turns)})
    return {
        'active': active, 'binary_sha256': identity['sha256'], 'protocol': identity['protocol_version'],
        'environment': identity['environment'], 'sessions': identity['sessions'],
        'widths': identity['widths'], 'retention_profile': identity['retention_profile'],
        'read_samples': identity['read_samples'], 'memory_only': identity['memory_only'],
        'provider_requests': json.loads((directory / 'completed.json').read_text())['requests'],
        'history': identity['history_turns'], 'rounds': identity['rounds'],
        'held_history': json.loads((directory / 'held-history.json').read_text()) if identity['hold_read'] else None,
        'held_read': json.loads((directory / 'held-read.json').read_text()) if identity['hold_read'] else None,
        'rpc_us': [{'phase': phase, 'method': method, **distribution(samples)}
                   for (phase, method), samples in rows.items()],
        'failures': [row for row in data['calls'] if 'failure' in row],
        'sent': sum(row['sent'] for row in data['calls']),
        'received': sum(row['received'] for row in data['calls']),
        'phases': data['phases'], 'resume_to_idle_us': data['resume_to_idle_us'],
    }


def records(result):
    arrays = ('phases', 'active', 'rpc_us', 'failures')
    yield {'run': {key: value for key, value in result.items() if key not in arrays}}
    for key in arrays:
        for row in result[key]:
            yield {key: row}


if __name__ == '__main__':
    import argparse
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('directory', type=Path)
    parser.add_argument('--jsonl', action='store_true')
    options = parser.parse_args()
    result = report(options.directory)
    if options.jsonl:
        for record in records(result):
            print(json.dumps(record, separators=(',', ':')))
    else:
        print(json.dumps(result, indent=2))
