"""Run TLC and Lean and validate their diagnostics for formal verification skills."""

import os
from pathlib import Path
import re
import subprocess
import sys

REQUEST_MODELS = ("RequestInput", "Summary", "Mailbox", "ProducerPolicy", "AgentStatus", "Monitoring", "WebProjection")
DURABLE_MODELS = ("FinalSettlement", "CodeModeReplay")

ROOT = Path(__file__).resolve().parents[1]
JAR = Path(os.environ.get("TLC_JAR", "~/.cache/tla/tla2tools.jar")).expanduser().resolve()
LEAN = os.environ.get("LEAN_BIN", "lean")


def run(command, cwd, *, failure=False):
    result = subprocess.run(command, cwd=cwd, stdout=subprocess.PIPE,
                            stderr=subprocess.STDOUT, text=True, check=False)
    if (result.returncode != 0) != failure:
        sys.exit(f"Unexpected exit {result.returncode} from {command}\n{result.stdout}")
    return result.stdout


def check_tlc(tmp, name, spec, config, rule=None):
    if rule:
        lines = config.splitlines()
        checks = [line for line in lines if line.startswith(("PROPERTY ", "INVARIANT "))]
        target = [line for line in checks if line.split()[-1] == rule]
        if len(target) != 1:
            sys.exit(f"Missing or ambiguous property {rule}")
        config = "\n".join(line for line in lines if line not in checks or line in target)
    (tmp / f"{name}.tla").write_text(spec)
    (tmp / f"{name}.cfg").write_text(config)
    output = run(["java", "-XX:+UseParallelGC", "-Xmx1g", "-jar", str(JAR), "-workers", "1",
                  "-fp", "0", "-seed", "1", "-noGenerateSpecTE", name], tmp, failure=bool(rule))
    if rule:
        if (f"Invariant {rule} is violated" not in output
                and f"Action property {rule} is violated" not in output
                and f"Temporal property {rule} was violated" not in output):
            sys.exit(output)
        path = re.findall(r"^State \d+: <(.*?)(?: line \d+,|>$)", output, re.MULTILINE)
        print(f"Rejected {rule}: {' -> '.join(path)}")
    else:
        if "Model checking completed. No error has been found." not in output:
            sys.exit(output)
        print(output.splitlines()[0])
        print(next(line for line in output.splitlines() if re.match(r"^\d+ states generated", line)))


def theorem_lines(source):
    declarations = {}
    for number, line in enumerate(source.splitlines(), 1):
        if not re.search(r"\btheorem\b", line) or line.lstrip().startswith("--"):
            continue
        match = re.match(r"\s*(?:@\[[^\]]+\]\s*)*(private\s+)?theorem\s+(\w+)(?=\s|:|$)", line)
        if not match or len(re.findall(r"\btheorem\b", line)) > 1:
            sys.exit(f"Unsupported theorem declaration on line {number}: {line.strip()}")
        if not match[1]:
            if match[2] in declarations:
                sys.exit(f"Duplicate theorem name on line {number}: {match[2]}")
            declarations[match[2]] = number
    return declarations


def check_lean(tmp, name, source, theorem=None):
    file = tmp / f"{name}.lean"
    file.write_text(source)
    output = run([LEAN, "-DwarningAsError=true", file.name], tmp, failure=bool(theorem))
    declarations = theorem_lines(source)
    if theorem:
        errors = re.findall(rf"^{name}\.lean:(\d+):\d+: error: (.*)$", output, re.MULTILINE)
        proof_errors = ("omega could not prove", "unsolved goals", "type mismatch",
                        "application type mismatch", "tactic 'rfl' failed", "tactic 'subst' failed")
        start = declarations[theorem]
        end = min((line for line in declarations.values() if line > start), default=len(source.splitlines()) + 1)
        proof_failed = re.search(rf"^'{name}\.{theorem}' depends on axioms: .*sorryAx", output, re.MULTILINE)
        if (not errors or not start <= int(errors[0][0]) < end
                or not errors[0][1].startswith(proof_errors) or not proof_failed):
            sys.exit(f"Expected a proof failure in {theorem}\n{output}")
        print(f"Rejected lean:{theorem}")
        return
    audited = dict(re.findall(rf"^'{name}\.(\w+)' (.*)$", output, re.MULTILINE))
    if not declarations or audited.keys() != declarations.keys():
        sys.exit(f"Incomplete axiom audit for {name}\n{output}")
    for label, audit in audited.items():
        if audit == "does not depend on any axioms":
            continue
        match = re.fullmatch(r"depends on axioms: \[(.*?)\]", audit)
        if not match or set(match[1].split(", ")) - {"propext", "Quot.sound"}:
            sys.exit(f"{label}: {audit}")
    print(output.strip())


def check_versions():
    version = run([LEAN, "--version"], ROOT)
    if "version 4.19.0," not in version:
        sys.exit(f"Expected Lean 4.19.0, got {version}")
    print(version.strip())
