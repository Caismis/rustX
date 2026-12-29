"""Stage a real Bash job and delay only the Client's preview reply."""

import subprocess
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.append(str(HERE.parent))


def prepare(src, source, witness, port):
    subprocess.run(["git", "apply", HERE / "client.patch"], cwd=src, check=True)
    if port:
        binding = b"let registry = &mut fixture.registry;"
        assert witness.count(binding) == 1
        witness = witness.replace(binding, binding + b'''
    registry.bind_job_owner(crate::runtime::identity::AgentId::new("job-owner"), Vec::new).unwrap();''')
    path = src / source
    code = path.read_bytes()
    assert code.endswith(b"}\n")
    path.write_bytes(code[:-2] + witness + b"}\n")


if __name__ == "__main__":
    from rust_witness import run

    run("promotion", "src/tools/background.rs", "tools::background::tests::promotion_with_pending_preview")
