#!/bin/bash
set -euo pipefail
cd "$1"
store=$HOME/.local/share/containers/storage
lower=$(python3 - "$store" <<'PY'
from pathlib import Path
import sys, json, hashlib
p=Path(sys.argv[1]); digest='bc6ab0d6d44ff4826e4cb8c1e6d801e185bfc42bb0753f8e2a30efc70db054c7'
img=next(a for a in json.loads((p/'overlay-images/images.json').read_text()) if 'mcr.microsoft.com/playwright@sha256:'+digest in a['names'])
manifest=(p/'overlay-images'/img['id']/'manifest').read_bytes()
assert hashlib.sha256(manifest).hexdigest()==digest
layers={l['id']:l for l in json.loads((p/'overlay-layers/layers.json').read_text())}
paths=[]
i=img['layer']
for layer in reversed(json.loads(manifest)['layers']):
 assert layers[i]['compressed-diff-digest']==layer['digest']
 paths.append(str(p/'overlay'/i/'diff')); i=layers[i].get('parent')
assert not i
print(':'.join(paths))
PY
)
mkdir -p image
export lower
exec unshare -Ur -m bash -ec '
mount -t overlay overlay -o ro,lowerdir="$lower" image
exec bwrap --die-with-parent --new-session --unshare-pid --ro-bind image / --dev /dev --proc /proc --tmpfs /tmp --tmpfs /root --tmpfs /opt --ro-bind web-console/node_modules /opt/rustx-node_modules --chdir / --clearenv --setenv PATH /usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin --setenv HOME /root --setenv LANG C.UTF-8 --setenv LC_ALL C.UTF-8 --setenv PLAYWRIGHT_BROWSERS_PATH /ms-playwright /bin/sh -ec '\''
test "$(fc-match --format="%{family}" Helvetica)" = "Liberation Sans"
exec node /opt/rustx-node_modules/@playwright/test/cli.js run-server --host 127.0.0.1 --port 0'\''
'
