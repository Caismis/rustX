"""Real WebSocket App Server capacity probe; process counters exclude its driver/provider.

Requires the already-installed websockets package. This is a bounded workload,
not a production capacity or P99 guarantee. No Pi or DeepSeek execution.
"""
import argparse
import asyncio
import base64
import collections
import hashlib
import json
import os
from pathlib import Path
import re
import signal
import sqlite3
import subprocess
import sys
import time
import urllib.request


from session_cost import SessionCost, environment
from turn_growth_oracle import PERMISSION_REMINDER, text_content

REPO = Path(__file__).resolve().parents[2]
TOKEN = 'capacity_fixture_' + 'x' * 48
PROTOCOL_VERSION = int(re.search(r'APP_SERVER_PROTOCOL_VERSION: u16 = (\d+)',
                       (REPO / 'src/app_server/protocol.rs').read_text())[1])


def input_target(target):
    if PROTOCOL_VERSION <= 108:
        return target
    return {key: target[key] for key in ('session_id', 'node_id', 'conversation_id')}


def canonical_messages(connection, thread):
    (row,) = connection.execute('SELECT id FROM conversations WHERE key = ?', (thread,)).fetchone()
    connection.create_function('rustx_conversation_row', 0, lambda: row)
    connection.create_function('rustx_conversation', 0, lambda: thread)
    connection.create_function('rustx_content_digest', 1, lambda value: hashlib.sha256(value.encode()).hexdigest())
    return [json.loads(data) for (data,) in connection.execute(
        'SELECT resolved_message_json FROM canonical_messages ORDER BY message_ordinal')]


def write(path, value):
    path.write_text(json.dumps(value, indent=2) + '\n')


def counter(pid):
    base = Path('/proc') / str(pid)
    return {name: (base / name).read_text() for name in ['stat', 'io', 'smaps_rollup', 'status']}


def retained_files(root):
    """Endpoint residency, not cumulative writes; include sparse allocation."""
    result = {}
    for path in root.rglob('*'):
        try:
            if not path.is_file():
                continue
            stat = path.stat()
        except FileNotFoundError:
            continue
        kind = next((kind for suffix, kind in [('.sqlite-wal', 'wal'),
                    ('.sqlite-shm', 'shm'), ('.sqlite', 'main')] if path.name.endswith(suffix)), 'other')
        group = result.setdefault(kind, {'files': 0, 'logical_bytes': 0,
                                         'allocated_bytes': 0, 'largest_logical_bytes': 0})
        group['files'] += 1
        group['logical_bytes'] += stat.st_size
        group['allocated_bytes'] += stat.st_blocks * 512
        group['largest_logical_bytes'] = max(group['largest_logical_bytes'], stat.st_size)
    return result


class ObservationFailure(AssertionError):
    pass


def _apply_option_patch(patch):
    return None if patch['type'] == 'clear' else patch['value']


def _apply_collections_patch(patch, base):
    if patch['type'] == 'replace':
        return list(patch['items'])
    remove = set(patch.get('remove') or ())
    upsert = patch.get('upsert') or ()
    if not remove and not upsert:
        return base
    items = [item for item in base if item['domain'] not in remove]
    for entry in upsert:
        domain = entry['domain']
        for idx, existing in enumerate(items):
            if existing['domain'] == domain:
                updated = dict(existing)
                for key in ('revision', 'total', 'loaded'):
                    if entry.get(key) is not None:
                        updated[key] = entry[key]
                if entry.get('next_offset') is not None:
                    updated['next_offset'] = _apply_option_patch(entry['next_offset'])
                items[idx] = updated
                break
        else:
            for key in ('revision', 'total', 'loaded', 'next_offset'):
                if entry.get(key) is None:
                    raise ObservationFailure(f'new collection frontier {domain} missing {key}')
            items.append({
                'domain': domain,
                'revision': entry['revision'],
                'total': entry['total'],
                'loaded': entry['loaded'],
                'next_offset': _apply_option_patch(entry['next_offset']),
            })
    items.sort(key=lambda item: item['domain'])
    return items


def _apply_read_cut_patch(patch, base):
    if patch['type'] == 'replace':
        return patch['value']
    next_cut = dict(base)
    if patch.get('through') is not None:
        next_cut['through'] = patch['through']
    for key in ('canonical_foreground', 'live', 'source_cut'):
        if patch.get(key) is not None:
            next_cut[key] = _apply_option_patch(patch[key])
    rev_remove = patch.get('domain_revisions_remove') or ()
    rev_upsert = patch.get('domain_revisions_upsert') or {}
    if rev_remove or rev_upsert:
        revs = dict(base['domain_revisions'])
        for key in rev_remove:
            revs.pop(key, None)
        revs.update(rev_upsert)
        next_cut['domain_revisions'] = revs
    cut_remove = patch.get('collection_cuts_remove') or ()
    cut_upsert = patch.get('collection_cuts_upsert') or {}
    if cut_remove or cut_upsert:
        cuts = dict(base['collection_cuts'])
        for key in cut_remove:
            cuts.pop(key, None)
        cuts.update(cut_upsert)
        next_cut['collection_cuts'] = cuts
    return next_cut


def _rebase_transcript_content(base, drop):
    rebased = []
    for binding in base:
        path = binding['path']
        if len(path) < 2 or path[0] != 'entries':
            raise ObservationFailure('non-entry binding in transcript.content')
        raw = path[1]
        if not raw.isdigit() or str(int(raw)) != raw:
            raise ObservationFailure('non-canonical entry index in transcript.content')
        index = int(raw)
        if index < drop:
            continue
        updated_path = list(path)
        updated_path[1] = str(index - drop)
        updated = dict(binding)
        updated['path'] = updated_path
        rebased.append(updated)
    return rebased


def _derive_transcript_content(entries, descriptors, start):
    derived = []
    for entry_index in range(start, len(entries)):
        entry = entries[entry_index]
        descriptor = next(
            (d for d in descriptors if d.get('transcript_cursor') == entry['cursor']),
            None,
        )
        if descriptor is None:
            continue
        for binding in descriptor.get('content') or ():
            if not binding['path']:
                raise ObservationFailure('descriptor content missing path')
            derived_binding = {
                'path': ['entries', str(entry_index), 'item', 'message', *binding['path'][1:]],
                'content_ref': binding['content_ref'],
                'deferred': binding['deferred'],
            }
            if 'source_path' in binding:
                derived_binding['source_path'] = binding['source_path']
            derived.append(derived_binding)
    return derived


def _trailing_transcript_messages(entries, take):
    if take == 0:
        return []
    messages = []
    for entry in reversed(entries):
        item = entry['item']
        if item.get('type') == 'message':
            messages.append(item['message'])
            if len(messages) == take:
                break
    messages.reverse()
    return messages


def _apply_shift_patch(patch, base, label):
    if patch['type'] == 'replace':
        return list(patch['items'])
    drop = patch['drop']
    if drop < 0 or drop > len(base):
        raise ObservationFailure(f'{label} shift drop exceeds base length')
    return list(base[drop:]) + list(patch.get('append') or ())


def _apply_in_flight_patch(patch, base):
    if patch['type'] == 'replace':
        return patch.get('value')
    if base is None:
        raise ObservationFailure('in_flight patch applied to absent in_flight')
    next_flight = dict(base)
    if patch.get('request_id') is not None:
        next_flight['request_id'] = _apply_option_patch(patch['request_id'])
    if patch.get('message_id') is not None:
        next_flight['message_id'] = patch['message_id']
    blocks_patch = patch.get('blocks')
    if blocks_patch is not None:
        if blocks_patch['type'] == 'replace':
            next_flight['blocks'] = list(blocks_patch['items'])
        else:
            base_blocks = base.get('blocks') or []
            keep = blocks_patch['keep']
            if keep < 0 or keep > len(base_blocks):
                raise ObservationFailure('in_flight blocks keep exceeds base length')
            next_blocks = list(base_blocks[:keep])
            for update in blocks_patch.get('updates') or ():
                idx = update['index']
                if idx < 0 or idx >= len(next_blocks):
                    raise ObservationFailure('in_flight block update index out of bounds')
                bp = update['patch']
                if bp['type'] == 'replace':
                    next_blocks[idx] = bp['block']
                elif bp['type'] == 'text_append':
                    target = next_blocks[idx]
                    if target.get('type') not in ('text', 'reasoning', 'refusal') or target['block_index'] != bp['block_index']:
                        raise ObservationFailure('in_flight text_append mismatch')
                    updated = dict(target)
                    updated['text'] = target['text'] + bp['append']
                    next_blocks[idx] = updated
                elif bp['type'] == 'arguments_append':
                    target = next_blocks[idx]
                    if target.get('type') != 'tool_call' or target['block_index'] != bp['block_index']:
                        raise ObservationFailure('in_flight arguments_append mismatch')
                    updated = dict(target)
                    updated['arguments'] = target['arguments'] + bp['append']
                    next_blocks[idx] = updated
                else:
                    raise ObservationFailure(f"unknown in_flight block patch {bp['type']}")
            next_blocks.extend(blocks_patch.get('append') or ())
            next_flight['blocks'] = next_blocks
    return next_flight


def _apply_attempt_patch(patch, base):
    if patch['type'] == 'replace':
        return patch.get('value')
    if base is None:
        raise ObservationFailure('attempt patch applied to absent attempt')
    next_attempt = dict(base)
    for key in ('attempt_id', 'attempt_id_source', 'last_usage', 'model', 'execution_settings'):
        if patch.get(key) is not None:
            next_attempt[key] = _apply_option_patch(patch[key])
    for key in ('phase', 'turn', 'foreground'):
        if patch.get(key) is not None:
            next_attempt[key] = patch[key]
    if patch.get('in_flight') is not None:
        next_attempt['in_flight'] = _apply_in_flight_patch(patch['in_flight'], base.get('in_flight'))
    return next_attempt


def apply_view_delta(current, delta):
    if delta['base_cursor'] != current['cursor']:
        raise ObservationFailure(f"delta base cursor mismatch: expected {delta['base_cursor']}, got {current['cursor']}")
    if int(delta['cursor']) <= int(current['cursor']):
        raise ObservationFailure(f"delta cursor {delta['cursor']} does not advance past {current['cursor']}")
    next_cut = _apply_read_cut_patch(delta['read_cut'], current['read_cut']) if delta.get('read_cut') is not None else current['read_cut']
    next_collections = _apply_collections_patch(delta['collections'], current['collections']) if delta.get('collections') is not None else current['collections']
    next_content = delta['content'] if delta.get('content') is not None else current['content']
    snap_patch = delta.get('snapshot')
    if snap_patch is None:
        next_snapshot = current['snapshot']
    else:
        base_snap = current['snapshot']
        next_snapshot = dict(base_snap)
        for key in ('settings_evidence', 'workflows', 'conversation_id', 'shutting_down', 'effective_approval_mode',
                    'trace_updates', 'inbound', 'pending_interactions', 'jobs', 'agents', 'statuses', 'context',
                    'capabilities', 'resources'):
            if snap_patch.get(key) is not None:
                next_snapshot[key] = snap_patch[key]
        for key in ('effective_plugins', 'durability_failure', 'model', 'model_status', 'todos', 'goal'):
            if snap_patch.get(key) is not None:
                next_snapshot[key] = _apply_option_patch(snap_patch[key])
        if snap_patch.get('message_descriptors') is not None:
            next_snapshot['message_descriptors'] = _apply_shift_patch(
                snap_patch['message_descriptors'], base_snap['message_descriptors'], 'message_descriptors')
        if snap_patch.get('transcript') is not None:
            tp = snap_patch['transcript']
            base_tr = base_snap['transcript']
            next_tr = dict(base_tr)
            for key in ('model_recovery', 'inherited_through', 'statistics', 'next_cursor'):
                if tp.get(key) is not None:
                    next_tr[key] = _apply_option_patch(tp[key])
            if tp.get('source_cut') is not None:
                sc = tp['source_cut']
                next_tr['source_cut'] = next_cut.get('source_cut') if sc['type'] == 'same_as_read_cut' else sc.get('value')
            if tp.get('collections') is not None:
                next_tr['collections'] = _apply_collections_patch(tp['collections'], base_tr.get('collections') or [])
            if tp.get('deferred_entries') is not None:
                next_tr['deferred_entries'] = tp['deferred_entries']
            if tp.get('entries') is not None:
                next_tr['entries'] = _apply_shift_patch(tp['entries'], base_tr.get('entries') or [], 'transcript.entries')
            if tp.get('content') is not None:
                cp = tp['content']
                if cp['type'] == 'replace':
                    next_tr['content'] = list(cp['items'])
                elif cp['type'] == 'shift_rebase':
                    next_tr['content'] = _rebase_transcript_content(base_tr.get('content') or [], cp['drop']) + list(cp.get('append') or ())
                elif cp['type'] == 'shift_from_descriptors':
                    rebased = _rebase_transcript_content(base_tr.get('content') or [], cp['drop'])
                    derived = _derive_transcript_content(next_tr.get('entries') or [], next_snapshot['message_descriptors'], cp['start'])
                    next_tr['content'] = rebased + derived
                else:
                    raise ObservationFailure(f"unknown transcript.content patch {cp['type']}")
            next_snapshot['transcript'] = next_tr
        if snap_patch.get('messages') is not None:
            mp = snap_patch['messages']
            if mp['type'] == 'shift_from_transcript':
                drop, take = mp['drop'], mp['take']
                if drop < 0 or drop > len(base_snap['messages']):
                    raise ObservationFailure('messages shift drop exceeds base length')
                derived = _trailing_transcript_messages(next_snapshot['transcript'].get('entries') or [], take)
                if len(derived) != take:
                    raise ObservationFailure(f'transcript contains only {len(derived)} messages, expected {take}')
                next_snapshot['messages'] = list(base_snap['messages'][drop:]) + derived
            else:
                next_snapshot['messages'] = _apply_shift_patch(mp, base_snap['messages'], 'messages')
        if snap_patch.get('trace') is not None:
            trp = snap_patch['trace']
            next_trace = dict(base_snap['trace'])
            for key in ('read_cut', 'next_cursor'):
                if trp.get(key) is not None:
                    next_trace[key] = _apply_option_patch(trp[key])
            for key in ('records', 'updates'):
                if trp.get(key) is not None:
                    next_trace[key] = trp[key]
            next_snapshot['trace'] = next_trace
        if snap_patch.get('attempt') is not None:
            next_snapshot['attempt'] = _apply_attempt_patch(snap_patch['attempt'], base_snap.get('attempt'))
    return {
        **current,
        'cursor': delta['cursor'],
        'read_cut': next_cut,
        'collections': next_collections,
        'content': next_content,
        'snapshot': next_snapshot,
    }


class Client:
    def __init__(self, ws, path, cost):
        self.cost = cost
        self.ws, self.path = ws, path
        self.sequence = 0
        self.pending = {}
        self.subscriptions = {}
        self.checkpoints = {}
        self.progress = {}
        self.changed = collections.defaultdict(asyncio.Event)
        self.ordinary = asyncio.Semaphore(6)
        self.metadata = asyncio.Semaphore(2)
        self.control = asyncio.Semaphore(2)
        self.task = asyncio.create_task(self.read())

    @classmethod
    async def open(cls, endpoint, path, cost):
        import websockets
        bearer = base64.urlsafe_b64encode(TOKEN.encode()).decode().rstrip('=')
        ws = await websockets.connect(endpoint,
                                      subprotocols=[f'rustx.app-server.v{PROTOCOL_VERSION}', 'rustx-token.' + bearer],
                                      compression=None, max_size=1048576, max_queue=32)
        self = cls(ws, path, cost)
        initialized = await self.call('initialize', {
            'protocol_version': PROTOCOL_VERSION, 'client': {'name': 'capacity', 'version': '1'},
            'presentation': {'images': False, 'questionnaires': False, 'reviews': False}})
        assert initialized['type'] == 'initialized', initialized
        return self

    def _record_view(self, thread, view):
        snapshot = view['snapshot']
        attempt = snapshot.get('attempt')
        if not attempt:
            return
        identity = attempt['attempt_id']
        progress = self.progress.get(thread)
        if not progress or progress['attempt_id'] != identity:
            progress = self.progress[thread] = {'attempt_id': identity}
        now = time.monotonic_ns()
        flight = attempt.get('in_flight') or {}
        if any(block.get('text') for block in flight.get('blocks', [])) or any(
                (entry.get('turn_process') or {}).get('attempt_id') == identity
                and entry['item'].get('message', {}).get('role') == 'assistant'
                for entry in snapshot['transcript'].get('entries', [])):
            progress.setdefault('output', now)
        phase = attempt['phase']
        if phase['type'] == 'settled':
            progress.setdefault('outcome', phase['outcome'])
            progress.setdefault('settled', now)
        self.changed[thread].set()

    def observe(self, params):
        target, view = params['target'], params['view']
        thread = target['conversation_id']
        registration = self.subscriptions.get(thread)
        if not registration or registration['target'] != target or registration['registration_id'] != params['registration_id']:
            return
        if int(view['cursor']) <= int(registration['after_cursor']):
            return
        registration['after_cursor'] = view['cursor']
        self.checkpoints[thread] = view
        self._record_view(thread, view)

    def observe_delta(self, params):
        target, delta = params['target'], params['delta']
        thread = target['conversation_id']
        registration = self.subscriptions.get(thread)
        if not registration or registration['target'] != target or registration['registration_id'] != params['registration_id']:
            return
        if int(delta['cursor']) <= int(registration['after_cursor']):
            return
        current = self.checkpoints.get(thread)
        if current is None or delta['base_cursor'] != registration['after_cursor']:
            raise ObservationFailure('session/delta gap')
        view = apply_view_delta(current, delta)
        registration['after_cursor'] = delta['cursor']
        self.checkpoints[thread] = view
        self._record_view(thread, view)

    async def wait_for_turn(self, thread, identity, field, timeout):
        async with asyncio.timeout(timeout):
            while True:
                progress = self.progress.get(thread)
                if progress and progress['attempt_id'] == identity and field in progress:
                    return progress
                self.changed[thread].clear()
                await self.changed[thread].wait()

    def notification(self, value, size):
        method = value['method']
        self.cost.deliveries[method] += 1
        self.cost.notifications['frames'] += 1
        self.cost.notifications['bytes'] += size
        self.cost.notification_bytes[method] += size
        if method == 'thread/status/changed':
            self.cost.status(self.path.stem, value['params'], time.monotonic_ns())
        elif method == 'session/view':
            self.observe(value['params'])
        elif method == 'session/delta':
            self.observe_delta(value['params'])
        elif method == 'session/observationUnavailable':
            if not self.pending:
                self.cost.call(method, self.path.stem, time.monotonic_ns(), 0, 0,
                               {'data': {'kind': 'observation_failure'}})
            raise ObservationFailure(method)

    async def read(self):
        try:
            with self.path.open('w') as log:
                async for raw in self.ws:
                    value = json.loads(raw)
                    if 'id' in value:
                        future, method, start, sent = self.pending.pop(value['id'])
                        self.cost.call(method, self.path.stem, start, sent, len(raw.encode()), value.get('error'))
                        log.write(json.dumps({'id': value['id'], 'method': method, 'ok': 'error' not in value}) + '\n')
                        if method == 'session/checkpoint' and 'result' in value:
                            cp = value['result']['checkpoint']
                            self.checkpoints[cp['read_cut']['conversation_id']] = cp
                        if method == 'session/subscribe' and 'result' in value:
                            receipt = value['result']
                            self.subscriptions[receipt['target']['conversation_id']] = receipt.copy()
                        if not future.cancelled():
                            future.set_result(value)
                    else:
                        self.notification(value, len(raw.encode()))
            if self.pending:
                raise ConnectionError("App Server disconnected")
        except BaseException as error:
            for future, *_ in self.pending.values():
                if not future.done():
                    future.set_exception(error)
            if not isinstance(error, asyncio.CancelledError):
                raise

    async def call(self, method, params, *, allow_unavailable=False, measure_expiry=False):
        lane = (self.control if method in ['turn/interrupt', 'session/detach']
                else self.metadata if method == 'thread/read' else self.ordinary)
        async with lane:
            self.sequence += 1
            identity = self.sequence
            future = asyncio.get_running_loop().create_future()
            raw = json.dumps({'jsonrpc': '2.0', 'id': identity, 'method': method, 'params': params})
            self.pending[identity] = future, method, time.monotonic_ns(), len(raw.encode())
            self.cost.peak_pending = max(self.cost.peak_pending, len(self.pending))
            try:
                await self.ws.send(raw)
                value = await asyncio.wait_for(future, 60)
            except BaseException as error:
                if pending := self.pending.pop(identity, None):
                    reason = str(error) if isinstance(error, ObservationFailure) else type(error).__name__
                    self.cost.call(method, self.path.stem, pending[2], pending[3], 0, {'data': {'kind': reason}})
                raise
            if (allow_unavailable and value.get('error', {}).get('data', {}).get('kind')
                    == 'observation_unavailable'):
                return None
            if measure_expiry and value.get('error', {}).get('data', {}).get('kind') == 'read_cut_expired':
                return None
            if error := value.get('error'):
                raise AssertionError((method, (error.get('data') or {}).get('kind', 'rpc_error')))
            return value['result']

    async def close(self):
        await self.ws.close()
        await self.task


async def hold_history(client, session):
    branch = {'session_id': session, 'node_id': None}
    trace = await client.call('session/traceHistory', {**branch, 'limit': 32})
    request = next(item for item in trace['page']['records'] if item['kind'] == 'request')
    detail = await client.call('session/traceHistoryDetail', {**branch, 'record_id': request['id']})
    cut = detail['page']['read_cut']
    entry = {key: cut['source_cut']['read'][key] for key in ('conversation_id', 'through')}
    blocks = {**branch, 'cut': entry, 'domain': 'messages.ledger:1.blocks', 'offset': 0, 'limit': 1}
    page = (await client.call('session/historyPage', blocks))['page']
    ref = page['items'][0]['content'][0]['content_ref']
    field = {'domain': detail['page']['domain'], 'item_offset': 0, 'path': []}
    first = await client.call('session/traceValueRead', {**branch, **field, 'cut': cut, 'offset': 0, 'max_bytes': 31})
    prefix = first['chunk']
    assert prefix['offset'] == 0 and prefix['next_offset'] == 31
    original = await client.call('session/historyContentRead', {**branch, 'cut': entry, 'content_ref': ref,
                                                              'offset': 0, 'max_bytes': 7})
    assert original['chunk']['next_offset'] == 7

    async def request_bytes(method, source, offset, selection=field):
        data = bytearray()
        while True:
            part = (await client.call(method, {**branch, **selection, 'cut': source,
                                                'offset': offset, 'max_bytes': 4096}))['chunk']
            assert part['offset'] == offset
            block = base64.b64decode(part['bytes_base64'], validate=True)
            assert 0 < len(block) <= 4096
            data.extend(block)
            offset += len(block)
            if part.get('next_offset') is None:
                assert offset == part['readable_end']
                return data
            assert part['next_offset'] == offset < part['readable_end']

    async def verify_request_fields():
        latest = await client.call('session/traceHistory', {**branch, 'limit': 32})
        last = next(item for item in reversed(latest['page']['records']) if item['kind'] == 'request')
        page = (await client.call('session/traceHistoryDetail', {**branch, 'record_id': last['id']}))['page']
        source = page['read_cut']
        position = {key: source['source_cut']['read'][key] for key in entry}
        selection = {**field, 'domain': page['domain']}
        whole = json.loads(await request_bytes('session/traceValueRead', source, 0, selection))['request']
        checked = 0
        for name in ('generation', 'predecessor', 'usage'):
            if not isinstance(whole[name], dict):
                continue
            domain = f"{page['domain']}.request.{name}"
            items = (await client.call('session/tracePage', {**branch, 'cut': source, 'domain': domain,
                                                           'limit': 32, 'offset': 0}))['page']['items']
            assert items, name
            for row in items:
                key = row['identity'].split('.')[-1]
                expected = whole[name][key]
                assert row['value'] == expected, (name, key)
                value = {**field, 'domain': domain, 'item_offset': int(row['offset'])}
                assert json.loads(await request_bytes('session/historyValueRead', position, 0, value)) == expected
                checked += 1
        return checked

    async def resume():
        reread = (await client.call('session/historyPage', blocks))['page']
        assert reread['items'] == page['items']
        suffix = await client.call('session/traceContentRead', {**branch, 'cut': cut, 'content_ref': ref,
                                                               'offset': 7, 'max_bytes': 4096})
        assert suffix['chunk']['offset'] == 7 and suffix['chunk']['complete']
        payload = b''.join(base64.b64decode(result['chunk']['data_base64'], validate=True)
                           for result in (original, suffix))
        assert payload == b'capacity turn session=0000 turn=0000'
        actual = base64.b64decode(prefix['bytes_base64'], validate=True)
        assert len(actual) == prefix['next_offset']
        actual += await request_bytes('session/historyValueRead', entry, len(actual))
        baseline = await request_bytes('session/traceValueRead', cut, 0)
        assert len(baseline) == prefix['readable_end']
        assert actual == baseline, (len(actual), len(baseline), prefix['next_offset'])
        return {'stable_page': True, 'message_bytes': len(payload), 'request_bytes': len(actual), 'fields_checked': await verify_request_fields(),
                'entry_through': entry['through'], 'journal_through': cut['through']}

    return resume


async def main(a):
    import websockets
    out = a.output.resolve()
    out.mkdir(parents=True, exist_ok=False)
    cost = SessionCost(out / 'session-cost.json')
    os.sched_setaffinity(0, [2, 8])
    assert subprocess.run(['pgrep', '-x', 'rustc'], capture_output=True).returncode != 0, 'compiler overlap'
    provider_sources = subprocess.check_output(
        ['git', 'ls-files', '--', 'test-support/fake-provider'], cwd=REPO, text=True).splitlines()
    inputs = {str(path.relative_to(REPO)): hashlib.sha256(path.read_bytes()).hexdigest()
              for path in [Path(__file__), Path(__file__).with_name('app-server-capacity-provider.py'),
                           Path(__file__).with_name('turn_growth_oracle.py'), Path(__file__).with_name('session_cost.py'),
                           *(REPO / name for name in provider_sources)] if path.is_file()}
    write(out / 'identity.json', {
        'binary': str(a.binary.resolve()), 'environment': environment(), 'read_samples': a.read_samples, 'hold_read': a.hold_read,
        'retention_profile': a.retention_profile,
        'sha256': hashlib.sha256(a.binary.read_bytes()).hexdigest(),
        'websockets': websockets.__version__, 'affinity': sorted(os.sched_getaffinity(0)),
        'sessions': a.sessions, 'history_turns': a.history, 'widths': a.widths,
        'rounds': a.rounds, 'cache_probes': a.cache_probes,
        'protocol_version': PROTOCOL_VERSION, 'memory_only': a.memory_only,
        'rotate_active': a.rotate_active,
        'idle_seconds': a.idle_seconds,
        'history_checkpoints': a.history_checkpoints,
        'session_names': 'Explicit fixture names; automatic title generation is not part of this workload.',
        'output': 'First nonempty live block or published transcript entry for the accepted attempt. '
                  'The transcript can follow settlement when the server coalesces in-flight views.',
        'retirement': 'Observe native idle after terminal delivery before starting another turn; CPU windows include these reads.',
        'scope': 'Actual native App Server over authenticated WebSocket. '
        'Single-process samples, not a production capacity/P99 guarantee. '
        'Driver and provider are siblings; only server PID resource counters are reported.',
        'inputs': inputs, 'tokio_workers': 4})
    if a.cpu_profiler:
        write(out / 'profiler.json', {
            'library': str(a.cpu_profiler.resolve()),
            'sha256': hashlib.sha256(a.cpu_profiler.read_bytes()).hexdigest(),
            'frequency': 250, 'signal': int(signal.SIGUSR2),
            'scope': 'Diagnostic only: native server CPU signal samples in the final active width. '
                     'No driver/provider CPU and no ordinary timing claims.'})
    seed_requests = a.sessions * a.history
    provider_log = (out / 'provider.stderr').open('w')
    provider = await asyncio.create_subprocess_exec(
        'uv', 'run', '--project', str(REPO / 'test-support/fake-provider'), '--frozen',
        'python', str(REPO / 'benchmarks/runtime/app-server-capacity-provider.py'),
        '--seed-requests', str(seed_requests), '--widths', ','.join(map(str, a.widths)),
        '--rounds', str(a.rounds),
        *(['--memory-only'] if a.memory_only else []),
        '--cache-probe-requests', str(24 + 2 * a.sessions if a.cache_probes else 0),
        stdout=asyncio.subprocess.PIPE, stderr=provider_log,
        env=os.environ | {'UV_OFFLINE': '1'})
    process = None
    clients = []
    phases, latencies, sessions, targets, owners = [], [], [], [], []
    threads = {}
    try:
        ready = json.loads(await asyncio.wait_for(provider.stdout.readline(), 30))
        base = f"http://127.0.0.1:{ready['port']}"

        async def control(path, post=False):
            def fetch():
                req = urllib.request.Request(base + '/__control/' + path,
                                             data=b'' if post else None)
                with urllib.request.urlopen(req, timeout=30) as response:
                    return json.load(response)
            return await asyncio.to_thread(fetch)

        async def gate(name):
            await control('observations/await?kind=gate_reached&name=' + name + '&count=1&timeoutMs=30000')

        config = out / 'rustx.toml'
        config.write_text(f'''[agent.model]
model = "fixture/capacity"
[providers.fixture]
protocol = "openai_chat_completions"
base_url = "{base}/v1"
api_key = "$RUSTX_CAPACITY_KEY"
[models."fixture/capacity"]
provider = "fixture"
id = "capacity-model"
context_window = 128000
max_output_tokens = 4096
[models."fixture/capacity".capabilities]
input_modalities = ["text"]
output_modalities = ["text"]
[models."fixture/capacity".compat]
chat_reasoning_replay = "omit"
[app_server]
max_resident_runtimes = {max(8, a.sessions)}
max_external_attachments = 512
max_connections = 32
idle_grace_seconds = 1
shutdown_deadline_seconds = 30
''')
        token = out / 'token'
        token.write_text(TOKEN)
        token.chmod(0o600)
        server_env = os.environ | {'RUSTX_CAPACITY_KEY': 'fixture', 'TOKIO_WORKER_THREADS': '4'}
        server_env.pop('RUSTX_RETENTION_PROFILE', None)
        profile = out / 'retention.json'
        if a.retention_profile:
            server_env['RUSTX_RETENTION_PROFILE'] = str(profile)
        if a.cpu_profiler:
            server_env.update(LD_PRELOAD=str(a.cpu_profiler.resolve()),
                              CPUPROFILE=str(out / 'active.cpu'),
                              CPUPROFILESIGNAL=str(int(signal.SIGUSR2)),
                              CPUPROFILE_FREQUENCY='250')
        workspaces = [out / 'workspaces' / str(index) for index in range(a.sessions)]
        for workspace in workspaces:
            workspace.mkdir(parents=True)
        process = await asyncio.create_subprocess_exec(
            str(a.binary.resolve()), 'app-server', '--listen', 'ws://127.0.0.1:0',
            '--config', str(config), '--runtime-root', str(out / 'runtime'),
            '--token-file', str(token),
            *(arg for workspace in workspaces for arg in ('--local-session-root', str(workspace))),
            cwd=out,
            env=server_env,
            stdout=asyncio.subprocess.PIPE, stderr=asyncio.subprocess.PIPE)
        stderr_log = (out / 'server.stderr').open('w')
        while True:
            line = (await asyncio.wait_for(process.stderr.readline(), 60)).decode()
            stderr_log.write(line)
            stderr_log.flush()
            assert line, 'server exited before readiness'
            if line.startswith('rustx app-server listening '):
                endpoint = line.strip().split()[-1]
                break

        async def drain():
            async for line in process.stderr:
                stderr_log.write(line.decode())
        draining = asyncio.create_task(drain())
        client = await Client.open(endpoint, out / 'client.log', cost)
        clients.append(client)

        async def sample(name):
            if a.retention_profile:
                profile.with_suffix('.request').touch()
            diagnostic = await client.call('server/diagnostics', {})
            cost.sample(name, process.pid, diagnostic['snapshot'])
            if a.retention_profile:
                cost.retention(profile)
            phases.append({'phase': name, 'monotonic_ns': time.monotonic_ns(),
                           'process': counter(process.pid), 'diagnostics': diagnostic['snapshot'],
                           'notifications': dict(cost.deliveries),
                           'retained_files': retained_files(out / 'runtime')})
            write(out / 'phases.json', phases)

        async def attach(session, observer=True, owner=client):
            started = time.monotonic_ns()
            target = (await owner.call('thread/resume', {'threadId': threads[session]}))['target']
            if cost.phase in ('initial_attach', 'reload'):
                cost.resumed(owner.path.stem, target, started)
            if observer:
                await subscribe(target, owner)
            return target

        async def subscribe(target, owner=client):
            checkpoint = (await owner.call('session/checkpoint', {'target': target, 'trace_records': []}))['checkpoint']
            await owner.call('session/subscribe', {'target': target, 'after_cursor': checkpoint['cursor']})

        turn_counts = collections.Counter()

        async def turn(index, expected='completed', accepted_turn=None):
            target = targets[index]
            turn = turn_counts[index]
            turn_counts[index] += 1
            began = time.monotonic_ns()
            acknowledgement = await owners[index].call('turn/start', {'target': input_target(target),
                'inputId': f'capacity-{index}-{turn}', 'content': [
                {'type': 'text', 'text': f'capacity turn session={index:04} turn={turn:04}'}]})
            accepted = time.monotonic_ns()
            if accepted_turn is not None:
                accepted_turn.set_result(acknowledgement['turnId'])
            thread, attempt = target['conversation_id'], acknowledgement['turnId']
            progress = await owners[index].wait_for_turn(thread, attempt, 'settled', 60)
            terminal = {'attempt_id': progress['attempt_id'], 'outcome': progress['outcome']}
            assert terminal['outcome']['type'] == expected, terminal
            finished = progress['settled']
            checks = 0
            deadline = time.monotonic() + 30
            while True:
                status = await owners[index].call('thread/read',
                    {'threadId': target['conversation_id']}, allow_unavailable=True)
                checks += 1
                if status is not None:
                    state = status['thread']['status']['type']
                    assert state in ['idle', 'active'], status
                    if state == 'idle':
                        break
                assert time.monotonic() < deadline, status
                await asyncio.sleep(0)
            first = (await owners[index].wait_for_turn(thread, attempt, 'output', 60))['output']
            assert began <= first and began <= finished
            return {'first_output_us': (first - began) / 1000,
                    'session': index, 'turn': turn, 'accepted_us': (accepted - began) / 1000,
                    'settled_us': (finished - began) / 1000,
                    'retirement_checks': checks, 'idle_us': (time.monotonic_ns() - began) / 1000,
                    'began_monotonic_ns': began, 'settled_monotonic_ns': finished,
                    'acknowledgement': acknowledgement, 'terminal': terminal}

        await sample('empty_server')
        for index, workspace in enumerate(workspaces):
            result = await client.call('thread/start', {'settings': {'cwd': str(workspace)}})
            session = result['session']['id']
            assert result['thread']['sessionId'] == session
            threads[session] = result['thread']['id']
            sessions.append(session)
            await client.call('session/name', {'session_id': session, 'name': f'Capacity {index}'})
        await sample('metadata_only')
        primary_connections = (a.sessions + 31) // 32
        for i in range(1, primary_connections):
            clients.append(await Client.open(endpoint, out / f'controller-{i}.log', cost))
        for index, session in enumerate(sessions):
            cost.phase = 'initial_attach'
            owner = clients[index % primary_connections]
            owners.append(owner)
            targets.append(await attach(session, observer=False, owner=owner))
            if index + 1 in set([1, 5, 8, 20, 32, 50, 64, a.sessions]):
                await sample(f'empty_attached_{index + 1}')
        for index, session in enumerate(sessions):
            cost.phase = 'initial_subscription'
            await subscribe(targets[index], owners[index])
            if index + 1 in set([1, 5, 8, 20, 32, 50, 64, a.sessions]):
                await sample(f'subscribed_{index + 1}')
        await sample('all_subscribed_empty')
        routing = [dict(target) for target in targets]
        write(out / 'routing.json', routing)
        if a.hold_read:
            start_view = (await client.call('session/checkpoint', {'target': targets[0], 'trace_records': []}))['checkpoint']
            held_cut = start_view['read_cut']
            params = {'target': targets[0], 'cut': held_cut, 'domain': 'pending_interactions', 'offset': 0, 'limit': 1}
            initial = await client.call('conversation/checkpointPage', params)
            assert not initial['page']['items']
        for seed in range(a.history):
            cost.phase = 'seed'
            for start in range(0, a.sessions, 8):
                await asyncio.gather(*(turn(i) for i in range(start, min(start + 8, a.sessions))))
            if seed == 0 and a.hold_read:
                cost.phase = 'history_prefix'
                resume_history = await hold_history(client, sessions[0])
            if seed + 1 in [1, a.history, *a.history_checkpoints]:
                await sample(f'seeded_history_{seed + 1}')
        if a.hold_read:
            end_view = (await client.call('session/checkpoint', {'target': targets[0], 'trace_records': []}))['checkpoint']
            latest = end_view['read_cut']
            cost.phase = 'unchanged_pending_after_append'
            assert held_cut['collection_cuts']['pending_primary'] == latest['collection_cuts']['pending_primary']
            assert held_cut['collection_cuts']['pending_children'] == latest['collection_cuts']['pending_children']
            held = await client.call('conversation/checkpointPage', params, measure_expiry=True)
            fresh = await client.call('conversation/checkpointPage', {**params, 'cut': latest})
            assert not fresh['page']['items']
            cost.phase = 'history_suffix'
            write(out / 'held-history.json', await resume_history())
            write(out / 'held-read.json', {'method': 'conversation/checkpointPage', 'domain': 'pending_interactions',
                'source': 'live', 'starting_view': start_view['cursor'], 'ending_view': end_view['cursor'],
                'same_generation': True, 'expired': held is None})
            assert held is not None and held['page']['items'] == initial['page']['items']
        if a.read_samples:
            for repeat in range(a.read_samples):
                cost.phase = 'initial_reads' if repeat == 0 else 'repeat_reads'
                for session in sessions:
                    params = {'session_id': session, 'node_id': None}
                    history = await client.call('session/history', {**params, 'at': {'type': 'latest'}, 'limit': 2})
                    window = history['window']
                    if before := window['page'].get('next_cursor'):
                        cost.phase = 'repeat_older' if repeat else 'initial_older'
                        await client.call('session/history', {**params, 'limit': 2,
                            'at': {'type': 'older', 'cut': window['cut'], 'before': before}})
                        cost.phase = 'repeat_reads' if repeat else 'initial_reads'
                    cut = window['cut']
                    entry = await client.call('session/historyPage', {**params, 'limit': 1, 'offset': 0,
                        'cut': {k: cut[k] for k in ('conversation_id', 'through')}, 'domain': 'messages.ledger:1.blocks'})
                    assert entry['page']['items']
                    trace = await client.call('session/traceHistory', {**params, 'before': None, 'limit': 16})
                    records = trace['page']['records']
                    if records:
                        await client.call('session/traceHistoryDetail', {**params, 'record_id': records[0]['id']})
            await sample('read_passes_finished')
        if a.idle_seconds:
            idle_began = time.monotonic()
            for seconds in a.idle_seconds:
                await asyncio.sleep(max(0, idle_began + seconds - time.monotonic()))
                # Manager diagnostics do not access conversation SQLite. Every
                # actor/subscription and its exact seeded history stay loaded.
                await sample(f'idle_{seconds}s')
        if a.cache_probes:
            # All endpoints below still hold every actor and subscription.
            # Diagnostic RPCs touch manager metadata, not conversation SQLite.
            idle_began = time.monotonic()
            await asyncio.sleep(32)
            await sample('cache_pages_idle')
            mixed_before = counter(process.pid)
            kept_warm = []
            for repeat in range(24):
                await asyncio.sleep(max(0, idle_began + 36 + repeat * 4 - time.monotonic()))
                kept_warm.append(await turn(repeat % 4))
            await asyncio.sleep(max(0, idle_began + 130 - time.monotonic()))
            await sample('cache_statements_idle')
            write(out / 'cache-kept-warm.json', {'before': mixed_before, 'after': counter(process.pid), 'rows': kept_warm,
                'scope': '24 turns in four sessions at16s/session while the other124 stay subscribed and idle. Counter window includes idle maintenance, not pure active CPU.'})
            inspect_before = counter(process.pid)
            inspect_began = time.monotonic_ns()
            checkpoint = await owners[a.sessions-2].call('session/checkpoint', {'target': targets[a.sessions-2], 'trace_records': []})
            history = await client.call('session/history', {'session_id': sessions[a.sessions-3], 'node_id': None, 'at': {'type': 'latest'}, 'limit': 32})
            content_ref = next(binding['content_ref']
                for descriptor in checkpoint['checkpoint']['snapshot']['message_descriptors']
                for binding in descriptor['content'] if binding['content_ref']['readable_end'] > 0)
            chunks = [await owners[a.sessions-2].call('conversation/contentRead', {
                'target': targets[a.sessions-2], 'agent_id': None, 'content_ref': content_ref,
                'offset': 0, 'max_bytes': 4096}) for _ in range(2)]
            assert chunks[0] == chunks[1]
            chunk = chunks[0]['chunk']
            assert chunk['content_ref'] == content_ref and chunk['offset'] == 0
            assert len(base64.b64decode(chunk['data_base64'], validate=True)) == chunk['end_offset']
            write(out / 'cache-inspector.json', {'checkpoint': checkpoint, 'history': history, 'chunks': chunks,
                'elapsed_ms': (time.monotonic_ns()-inspect_began)/1e6,
                'before': inspect_before, 'after': counter(process.pid)})
            for label in ['cold', 'warm']:
                before = counter(process.pid)
                rows = [await turn(index) for index in range(a.sessions)]
                write(out / f'cache-rotation-{label}.json', {'before': before, 'after': counter(process.pid), 'rows': rows,
                    'scope': 'One sequential turn per session. Cold excludes sessions0..3 kept active and the two Inspector targets when aggregating cold-eligible rows; warm repeats the same order promptly.'})
                await sample('cache_rotation_' + label)
        if not a.memory_only:
            for width in a.widths:
                before = counter(process.pid)
                profiling = a.cpu_profiler is not None and width == a.widths[-1]
                if profiling:
                    process.send_signal(signal.SIGUSR2)
                for repeat in range(a.rounds):
                    cost.phase = f'{"held" if not repeat else "running"}_{width}'
                    if repeat:
                        await asyncio.gather(*(control(f'gates/active-{width}-{repeat}-{i}/release', True)
                                               for i in range(width)))
                    start = repeat * width if a.rotate_active else 0
                    tasks = [asyncio.create_task(turn((start + i) % a.sessions)) for i in range(width)]
                    if repeat == 0:
                        await asyncio.gather(*(gate(f'active-{width}-{repeat}-{i}') for i in range(width)))
                        await sample(f'active_held_{width}')
                        release_ns = time.monotonic_ns()
                        await asyncio.gather(*(control(f'gates/active-{width}-{repeat}-{i}/release', True)
                                               for i in range(width)))
                    else:
                        release_ns = None
                    rows = await asyncio.gather(*tasks)
                    latencies.append({'width': width, 'repeat': repeat, 'turns': rows,
                                      'held': repeat == 0, 'release_began_ns': release_ns})
                if profiling:
                    process.send_signal(signal.SIGUSR2)
                await sample(f'active_finished_{width}')
                write(out / f'active-{width}.json', {'before': before, 'after': counter(process.pid),
                                                   'rows': [r for r in latencies if r['width'] == width]})
            for copy in range(3):
                observer = await Client.open(endpoint, out / f'observer-{copy}.log', cost)
                clients.append(observer)
                for index in range(8 + 8 * copy, min(16 + 8 * copy, a.sessions - 1)):
                    await owners[index].call('session/detach', {'target': targets[index]})
                    await attach(sessions[index], owner=observer)
                    targets[index] = None
            await sample('extra_controller_connections')
            for session in sessions:
                await client.call('session/history', {'session_id': session, 'node_id': None,
                                                      'at': {'type': 'latest'}, 'limit': 32})
            await sample('history_browsed')
            task = asyncio.create_task(turn(0))
            await gate('browse')
            await client.call('session/traceHistory', {'session_id': sessions[0], 'node_id': None,
                                                       'before': None, 'limit': 16})
            await control('gates/browse/release', True)
            await task
            slow = await Client.open(endpoint, out / 'slow-client.log', cost)
            clients.append(slow)
            slow_index = a.sessions - 1
            await owners[slow_index].call('session/detach', {'target': targets[slow_index]})
            slow_target = await attach(sessions[slow_index], owner=slow)
            targets[slow_index] = None
            slow_turn = turn_counts[slow_index]
            turn_counts[slow_index] += 1
            await slow.call('turn/start', {'target': input_target(slow_target), 'inputId': f'capacity-{slow_index}-{slow_turn}', 'content': [
                {'type': 'text', 'text': f'capacity turn session={slow_index:04} turn={slow_turn:04}'}]})
            await gate('slow')
            slow.task.cancel()
            await slow.task
            await sample('slow_consumer_held')
            await control('gates/slow/release', True)
            deadline = time.monotonic() + 30
            while (await client.call('server/diagnostics', {}))['snapshot']['active_roots']:
                assert time.monotonic() < deadline
                await asyncio.sleep(0.01)
            history = await client.call('session/history', {'session_id': sessions[slow_index],
                                                            'node_id': None, 'at': {'type': 'latest'},
                                                            'limit': 32})
            write(out / 'slow-completed-history.json', history)
            await sample('slow_consumer_settled')
            await slow.ws.close()
            clients.remove(slow)
            accepted_turn = asyncio.get_running_loop().create_future()
            cancel = asyncio.create_task(turn(0, 'cancelled', accepted_turn))
            await gate('cancel')
            attempt = await asyncio.wait_for(accepted_turn, 30)
            await owners[0].wait_for_turn(targets[0]['conversation_id'], attempt, 'output', 15)
            began = time.monotonic_ns()
            await client.call('turn/interrupt', {'target': targets[0], 'turnId': attempt})
            cancelled = await cancel
            await control('observations/await?kind=client_disconnected&count=1&timeoutMs=30000')
            await control('gates/cancel/release', True)
            await control(f"observations/await?kind=response_completed&count={ready['steps']}&timeoutMs=30000")
            write(out / 'cancellation.json', {'cancel_to_settled_us': (time.monotonic_ns() - began) / 1000,
                                             'turn': cancelled})
        for index, target in enumerate(targets):
            if target is not None:
                await owners[index].call('session/detach', {'target': target})
        for observer in clients[1:]:
            await observer.close()
        clients[:] = [client]
        deadline = time.monotonic() + 30
        while True:
            diagnostic = (await client.call('server/diagnostics', {}))['snapshot']
            if diagnostic['loaded'] == diagnostic['loading'] == diagnostic['unloading'] == 0:
                break
            assert time.monotonic() < deadline, diagnostic
            await asyncio.sleep(0.1)
        await sample('all_unloaded')
        for cycle in range(3):
            cost.phase = 'reload'
            reused = [await attach(s, observer=False) for s in sessions[:min(8, a.sessions)]]
            for target in reused:
                await client.call('session/checkpoint', {'target': target, 'trace_records': []})
                await client.call('session/detach', {'target': target})
            deadline = time.monotonic() + 30
            while True:
                diagnostic = (await client.call('server/diagnostics', {}))['snapshot']
                if diagnostic['loaded'] == diagnostic['loading'] == diagnostic['unloading'] == 0:
                    break
                assert time.monotonic() < deadline, diagnostic
                await asyncio.sleep(0.1)
            await sample(f'reload_unload_cycle_{cycle}')
        await client.close()
        clients.clear()
        process.send_signal(signal.SIGTERM)
        assert await asyncio.wait_for(process.wait(), 60) == 0
        await draining
        stderr_log.close()
        report = await control('shutdown', True)
        write(out / 'provider-report.json', report)
        provider_output = (await provider.stdout.read()).decode()
        (out / 'provider.stdout').write_text(provider_output)
        assert await asyncio.wait_for(provider.wait(), 30) == 0
        assert report['ok'] and report['requestCount'] == ready['steps'], report
        expected_turns = collections.Counter()
        request_bindings = []
        for request in report['requests']:
            body = request['body']
            if isinstance(body, str):
                body = json.loads(body)
            markers = re.findall(r'capacity turn session=(\d{4}) turn=(\d{4})',
                                 json.dumps(body['messages']))
            assert markers, request['index']
            index, turn = map(int, markers[-1])
            assert turn == expected_turns[index]
            assert markers == [(f'{index:04}', f'{i:04}') for i in range(turn + 1)]
            expected_turns[index] += 1
            request_bindings.append({'index': request['index'], 'session': index, 'turn': turn})
        assert expected_turns == turn_counts
        write(out / 'request-bindings.json', request_bindings)
        databases = sorted((out / 'runtime').rglob('sessions/*/store.sqlite'))
        assert len(databases) == a.sessions, len(databases)
        native = []
        for db in databases:
            files = {suffix or 'main': (Path(str(db) + suffix).stat().st_size
                                        if Path(str(db) + suffix).exists() else 0)
                     for suffix in ['', '-wal', '-shm']}
            connection = sqlite3.connect(f'file:{db}?mode=ro', uri=True)
            assert connection.execute('PRAGMA integrity_check').fetchone()[0] == 'ok'
            index = next(i for i, target in enumerate(routing)
                         if target['session_id'] == db.parent.name)
            messages = canonical_messages(connection, routing[index]['conversation_id'])
            users = [m for m in messages if m['role'] == 'user']
            assert len(users) == turn_counts[index] + 1
            assert text_content(users[1]['content']) == PERMISSION_REMINDER
            del users[1]
            assistants = [m for m in messages if m['role'] == 'assistant']
            assert len(assistants) == turn_counts[index]
            for turn, user in enumerate(users):
                assert user['content'] == [{'type': 'text',
                    'text': f'capacity turn session={index:04} turn={turn:04}'}]
            for turn, assistant in enumerate(assistants):
                text = 'capacity response'
                if not a.memory_only and turn == len(assistants) - 1:
                    if index == slow_index:
                        text = 'S' * 32768
                    elif index == 0:
                        text = 'partial'
                assert assistant['content'] == [{'type': 'text', 'text': text}]
            assert not any('forbidden' in json.dumps(m) for m in messages)
            native.append({'path': str(db.relative_to(out)),
                           'session_index': index, 'messages': len(messages),
                           'events': connection.execute('SELECT count(*) FROM entries WHERE wire_sequence IS NOT NULL').fetchone()[0],
                           'pages': connection.execute('PRAGMA page_count').fetchone()[0],
                           'free_pages': connection.execute('PRAGMA freelist_count').fetchone()[0],
                           'page_size': connection.execute('PRAGMA page_size').fetchone()[0],
                           'post_process_exit_files': files})
            backup_dir = out / 'native-snapshots'
            backup_dir.mkdir(exist_ok=True)
            backup_path = backup_dir / f'{index:04}.sqlite'
            backup = sqlite3.connect(backup_path)
            connection.backup(backup)
            backup.close()
            native[-1]['consistent_backup_bytes'] = backup_path.stat().st_size
            native[-1]['consistent_backup_sha256'] = hashlib.sha256(backup_path.read_bytes()).hexdigest()
            connection.close()
        write(out / 'native-closed.json', native)
        write(out / 'completed.json', {'accepted': True, 'requests': ready['steps'],
                                        'turn_counts': dict(turn_counts), 'phases': len(phases)})
        assert all(hashlib.sha256((REPO / name).read_bytes()).hexdigest() == digest
                   for name, digest in inputs.items())
        print(json.dumps({'accepted': True, 'requests': ready['steps'], 'sessions': a.sessions}), flush=True)
    finally:
        for client in clients:
            try:
                await client.ws.close()
            except Exception:
                pass
        for child in [process, provider]:
            if child is not None and child.returncode is None:
                child.terminate()
                try:
                    await asyncio.wait_for(child.wait(), 15)
                except asyncio.TimeoutError:
                    child.kill()
                    await child.wait()
        cost.save()
        provider_log.close()


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--binary', type=Path, required=True)
    parser.add_argument('--output', type=Path, required=True)
    parser.add_argument('--sessions', type=int, default=128)
    parser.add_argument('--history', type=int, default=8)
    parser.add_argument('--widths', type=int, nargs='+', default=[1, 4, 8])
    parser.add_argument('--rounds', type=int, default=16)
    parser.add_argument('--retention-profile', action='store_true')
    parser.add_argument('--hold-read', action='store_true')
    parser.add_argument('--read-samples', type=int, default=0)
    parser.add_argument('--cpu-profiler', type=Path)
    parser.add_argument('--rotate-active', action='store_true', help='Advance the active session group each repeat instead of keeping a fixed prefix')
    parser.add_argument('--idle-seconds', type=int, nargs='+', default=[], help='Sample unchanged loaded memory at these seconds after seeding; requires memory-only')
    parser.add_argument('--history-checkpoints', type=int, nargs='+', default=[], help='Sample these completed history depths in the same loaded process')
    parser.add_argument('--memory-only', action='store_true', help='Measure empty/seeded memory and native close/reload checks without active, browse, slow-consumer or cancel scenarios')
    parser.add_argument('--cache-probes', action='store_true', help='Measure page/statement idle windows, four warm sessions, Inspector and cold/warm128-session rotation')
    options = parser.parse_args()
    assert (1 if options.memory_only else 2) <= options.sessions <= 256
    assert options.memory_only or max(options.widths) <= options.sessions
    assert options.history > 0 and options.rounds > 0 and options.read_samples >= 0
    assert (options.history_checkpoints == sorted(set(options.history_checkpoints))
            and all(0 < depth <= options.history for depth in options.history_checkpoints))
    assert not options.idle_seconds or (options.memory_only and not options.cache_probes
        and options.idle_seconds == sorted(set(options.idle_seconds)) and min(options.idle_seconds) > 0)
    assert not options.cache_probes or options.sessions >= 8
    asyncio.run(main(options))
