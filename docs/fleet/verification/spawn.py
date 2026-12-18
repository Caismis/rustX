"""Exhaustive BFS of one spawn competing with an invite for the final slot.
Each edge is one atomic owner transition. Process loss erases only the preflight.
The operation key persists on native resources. No native resource rollback.
"""
from collections import deque
from typing import NamedTuple

class State(NamedTuple):
    run: str = 'old'
    creator: bool = True
    job: str = 'new'
    workspaces: int = 0
    sessions: int = 0
    ready: bool = False
    invite: bool = False
    binding: str = 'free'
    bad: bool = False

def edges(s, bug):
    put = s._replace
    valid = s.run == 'old' and s.creator
    pending = s.job == 'reserved'
    if s.run == 'old':
        yield 'Stop', put(run='off')
        if s.creator:
            yield 'creator leaves', put(creator=False)
        if not s.invite and (s.job not in ('reserved', 'done') or bug == 'capacity'):
            yield 'Invite', put(invite=True)
    if s.run == 'off':
        yield 'Restart', put(run='new')
    if s.run != 'deleted':
        yield 'DeleteFleet', put(run='deleted',invite=False,binding='free' if s.binding=='bound' else s.binding)
    if valid and not s.invite and s.job=='new':
        yield 'reserve', put(job='reserved')
    if pending:
        if not valid or s.binding!='free':
            yield 'abort', put(job='aborted',ready=False)
        if valid and not s.workspaces:
            yield 'create workspace', put(workspaces=1)
        if valid and s.workspaces and (not s.sessions or (bug=='retry' and not s.ready)):
            yield 'ensure session', put(sessions=s.sessions+1,ready=True)
        if valid and s.sessions and s.binding=='free' and not s.ready:
            yield 'recover by key', put(ready=True)
        if s.ready and (valid or bug=='stale') and (s.binding=='free' or bug=='target'):
            yield 'bind + edges + finish', put(binding='bound',job='done',ready=False,bad=not valid or s.binding!='free')
    if s.sessions and s.binding=='free':
        for action in ('branch changed','native delete','other fleet'):
            yield action, put(binding=action)
    if s.ready:
        yield 'crash/reopen', put(ready=False)
    # With no volatile preflight a crash is a self-loop.

def check(bug):
    q=deque([(State(),())]); seen=set(); n=0
    while q:
        s,path=q.popleft()
        if s in seen: continue
        seen.add(s)
        if s.bad or s.sessions>1 or (s.invite and s.job in ('reserved','done')):
            assert bug, (s,path)
            print(bug,' -> '.join(path)); return
        for label,t in edges(s,bug):
            n+=1; q.append((t,path+(label,)))
    assert not bug, bug
    print('safe',len(seen),'states',n,'edges')

for mutation in ('','capacity','stale','target','retry'):
    check(mutation)
