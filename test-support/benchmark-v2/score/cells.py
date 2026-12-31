"""Build full-owner scoring cells for the public Benchmark v2 cases.

A Cell is (case, owners, arm, mode, side, rep). Its tree is the production
port plus the shared fixture fixes, the fault patch when side is `fault`, the
earlier checks when arm is `base` and the discovery withholding when mode is
`discovery`. The tree also carries a workflow restricted to the owner jobs, so
equal tree hashes mean equal owners and equal checks. Cells with equal trees
are one run. Repetitions are separate runs of the same tree.
"""

import argparse
import contextlib
import csv
import dataclasses
import hashlib
import json
import os
import random
import re
import subprocess as sp
import sys
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
REGISTRATION = HERE.parent
REPO = REGISTRATION.parents[1]
sys.path.insert(0, str(REPO / "test-support"))
import ci_experiment  # noqa: E402

PORT = "4866c45d9e26d769e00d88c6209aa8dd865e6d86"
BASE = ci_experiment.BASE
# Fixture stabilizations made after the port. Every arm and side gets them.
FIXTURE_FIXES = {
    "77468a246af67aa5038b71e6e45377d1f8e28695": ("tests/scripted/app_server/source_repair.rs",),
    "7fcef02f2005b1f11dbd1c0a909253103d722ff6": (
        "tests/scripted/app_server/transports.rs",
        "src/tools/mcp/fixture.rs",
    ),
}
ARMS = ("base", "combined")
MODES = ("retention", "discovery")
SIDES = ("clean", "fault")
REPS = (1, 2)
SEED = 757
WORKFLOW = ".github/workflows/score.yml"
# The coverage jobs of each owner. The workflow keeps their `needs` closure.
OWNER_JOBS = {
    "root": ("rust-contracts-report", "rust-boundaries-report"),
    "types": ("rust-contracts-post",),
    "execution": ("rust-contracts-post",),
    "durable": ("rust-contracts-post",),
    "web": ("web-client", "browser-report"),
}
MEMBER_SUITES = ("members", "supervisor", "client")
MEMBER_EVIDENCE = (
    *(f"${{{{ runner.temp }}}}/{suite}.json" for suite in MEMBER_SUITES),
    "${{ runner.temp }}/members-pack/manifest.json",
)
FULL_BROWSER = '{"selection":"full","shards":[1,2,3,4,5,6],"specs":[],"presentation":false}'
# Registered patches per case and kind: (path relative to the registration,
# `git apply` flags). A missing kind falls back to drafts/<case>.<kind>.patch.
Z = ("--unidiff-zero",)
PATCHES = {
    "lock": {"fault": ("ownership/lock.patch", ()), "discovery": ("ownership/lock.discovery.patch", ())},
    "reconcile": {
        "fault": ("ownership/reconcile.patch", ()),
        "discovery": ("ownership/reconcile.discovery.patch", ()),
    },
    "compaction": {
        "fault": ("ownership/compaction.patch", ()),
        "discovery": ("ownership/compaction.discovery.patch", ()),
    },
    "projection": {
        "fault": ("web-main/projection-fault.patch", Z),
        "discovery": ("web-main/projection-discovery.patch", Z),
    },
    "deletion": {
        "fault": ("web-branch/deletion-fault.patch", Z),
        "discovery": ("web-branch/deletion-discovery.patch", Z),
    },
    "gesture": {
        "fault": ("web-branch/gesture-fault.patch", Z),
        "discovery": ("web-branch/gesture-discovery.patch", Z),
    },
    # The port already contains the registered reference, so the fault reverses it.
    "feed": {"fault": ("feed-reference.patch", (*Z, "--reverse"))},
    "goal": {"fault": ("goal/fault.patch", ())},
    "mcp": {"fault": ("../study/runtime/690.patch", ())},
    "execution": {"fault": ("../study/client/718.patch", ())},
}


class Unavailable(Exception):
    """A cell whose registered inputs are missing or do not apply."""


@dataclasses.dataclass(frozen=True)
class Cell:
    case: str
    owners: tuple
    arm: str
    mode: str
    side: str
    rep: int

    @property
    def branch(self):
        return f"score/{self.case}-{self.arm}-{self.mode}-{self.side}"

    @property
    def key(self):
        return f"{self.case}-{self.arm}-{self.mode}-{self.side}-{self.rep}"


def public_cases():
    with (REGISTRATION / "public.tsv").open() as tsv:
        return {r["case"]: r for r in csv.DictReader(tsv, delimiter="\t")}


def plan(cases, modes=MODES, reps=REPS):
    """Every cell in registration order with Random(757) arm order.

    The generator draws for every registered case, mode, repetition and side,
    so selecting a subset never changes the order of the remaining cells.
    """
    rng = random.Random(SEED)
    rows = public_cases()
    unknown = set(cases) - set(rows)
    if unknown:
        raise ValueError(f"unregistered cases: {sorted(unknown)}")
    for case, row in rows.items():
        owners = tuple(row["owners"].split(","))
        for mode in MODES:
            for rep in REPS:
                for side in SIDES:
                    arms = rng.sample(ARMS, 2)
                    if case in cases and mode in modes and rep in reps:
                        for arm in arms:
                            yield Cell(case, owners, arm, mode, side, rep)


def git(*args, cwd=None, env=None):
    return sp.run(["git", *args], cwd=cwd, env=env, stdout=sp.PIPE, text=True, check=True).stdout.strip()


def sha256(data):
    return hashlib.sha256(data).hexdigest()


def fixture_patch():
    return b"".join(
        sp.check_output(["git", "diff", "--binary", f"{commit}^", commit, "--", *paths], cwd=REPO)
        for commit, paths in FIXTURE_FIXES.items()
    )


# Workflow construction -------------------------------------------------------

JOB = re.compile(r"^  ([A-Za-z0-9_-]+):\s*$")


def split_jobs(text):
    head, sep, body = text.partition("\njobs:\n")
    if not sep:
        raise ValueError("workflow has no jobs")
    jobs, pending, current = {}, [], None
    for line in body.splitlines(keepends=True):
        match = JOB.match(line)
        if match:
            current = match[1]
            jobs[current] = pending + [line]
            pending = []
        elif line.startswith("  #") or not line.strip():
            pending.append(line)
        else:
            if current is None:
                raise ValueError(f"unexpected line before the first job: {line!r}")
            jobs[current] += pending + [line]
            pending = []
    return head + "\n", jobs


def needs_of(lines):
    for i, line in enumerate(lines):
        match = re.match(r"^    needs:\s*(.*?)\s*$", line)
        if not match:
            continue
        value = match[1]
        if value.startswith("["):
            return [n.strip() for n in value.strip("[]").split(",") if n.strip()]
        if value:
            return [value]
        found = []
        for item in lines[i + 1 :]:
            entry = re.match(r"^      - (\S+)\s*$", item)
            if not entry:
                break
            found.append(entry[1])
        return found
    return []


def closure(jobs, seeds):
    keep, todo = [], list(seeds)
    while todo:
        job = todo.pop()
        if job == "plan" or job in keep:
            continue
        if job not in jobs:
            raise ValueError(f"workflow has no job {job}")
        keep.append(job)
        todo += needs_of(jobs[job])
    return [job for job in jobs if job in keep]


def rewrite_job(name, lines):
    text = "".join(lines)
    text = re.sub(r"(?m)^    needs: plan\n", "", text)
    text = re.sub(
        r"(?m)^(    needs: )\[(.*)\]$",
        lambda m: m[1] + "[" + ", ".join(n.strip() for n in m[2].split(",") if n.strip() != "plan") + "]",
        text,
    )
    text = re.sub(r"(?m)^      - plan\n", "", text)
    text = re.sub(r"(?m)^    if: fromJSON\(needs\.plan\.outputs\.run\)\['[^']+'\]\n", "", text)
    text = re.sub(
        r"(?m)^    if: \$\{\{ !cancelled\(\) && needs\.plan\.result == 'success' && "
        r"fromJSON\(needs\.plan\.outputs\.run\)\['[^']+'\] \}\}$",
        "    if: ${{ !cancelled() }}",
        text,
    )
    text = text.replace("${{ fromJSON(needs.plan.outputs.browser).shards }}", "[1, 2, 3, 4, 5, 6]")
    text = text.replace("${{ needs.plan.outputs.browser }}", "'" + FULL_BROWSER + "'")
    text = text.replace("${{ fromJSON(needs.plan.outputs.plan).profile == 'full' && '2' || '1' }}", "'2'")
    text = re.sub(r"(?m)^(\s+save-if:) .*$", r"\1 true", text)
    if name == "web-client":
        text = text.replace(
            "        run: pnpm exec vitest run\n",
            "        run: pnpm exec vitest run --reporter=default --reporter=json"
            " --outputFile.json=score-report/vitest.json\n",
        )
        text = text.rstrip("\n") + "\n" + upload("score-vitest", "web-console/score-report/")
    if name == "rust-contracts-post":
        # The receipts and the pack manifest name each binary in the order member_tests.py runs them.
        text = text.rstrip("\n") + "\n" + upload("score-members", "${{ runner.temp }}/*.log", *MEMBER_EVIDENCE)
    if "needs.plan" in text or re.search(r"\bplan\b\]", text):
        raise ValueError(f"{name} still depends on the plan job")
    return text.rstrip("\n") + "\n\n"


def upload(name, path, *more):
    paths = f"{path}\n" if not more else "|\n" + "".join(f"            {p}\n" for p in (path, *more))
    return (
        "      - name: Upload per-test evidence for scoring\n"
        "        if: always()\n"
        "        uses: actions/upload-artifact@v7\n"
        "        with:\n"
        f"          name: {name}\n"
        f"          path: {paths}"
        "          if-no-files-found: ignore\n"
    )


def header_env(head):
    match = re.search(r"(?m)^env:\n((?:  .*\n)+)", head)
    lines = match[1].splitlines() if match else []
    env = dict(line.strip().split(": ", 1) for line in lines if line.strip() and not line.strip().startswith("#"))
    env["PROPTEST_RNG_SEED"] = "'757'"
    env["RUSTX_FC_SEED"] = "'757'"
    return "".join(f"  {key}: {value}\n" for key, value in env.items())


def score_workflow(ci_text, owners):
    head, jobs = split_jobs(ci_text)
    seeds = [job for owner in owners for job in owner_jobs(owner)]
    kept = closure(jobs, seeds)
    body = "".join(rewrite_job(name, jobs[name]) for name in kept)
    aliases = set(re.findall(r"(?m)^\s+- \*([A-Za-z0-9_-]+)\s*$", body))
    anchors = set(re.findall(r"&([A-Za-z0-9_-]+)\s*$", body, re.M))
    if aliases - anchors:
        raise ValueError(f"aliases without anchors: {sorted(aliases - anchors)}")
    if "${{ secrets." in body:
        raise ValueError("owner jobs must not use secrets")
    return (
        f"name: Benchmark score ({','.join(owners)})\n"
        "run-name: ${{ github.ref_name }} ${{ github.sha }}\n\n"
        "on:\n  push:\n    branches:\n      - 'score/**'\n\n"
        "permissions:\n  contents: read\n\n"
        "env:\n" + header_env(head) + "\n"
        "jobs:\n" + body.rstrip("\n") + "\n"
    ), kept


def owner_jobs(owner):
    if owner not in OWNER_JOBS:
        raise ValueError(f"no per-test evidence for owner {owner}")
    return OWNER_JOBS[owner]


# Tree construction -----------------------------------------------------------


@contextlib.contextmanager
def scratch():
    with tempfile.TemporaryDirectory(prefix="score-") as tmp:
        work = Path(tmp) / "tree"
        work.mkdir()
        env = dict(
            os.environ,
            GIT_DIR=git("rev-parse", "--absolute-git-dir", cwd=REPO),
            GIT_WORK_TREE=str(work),
            GIT_INDEX_FILE=str(Path(tmp) / "index"),
        )
        yield work, env


@contextlib.contextmanager
def environment(env):
    saved = dict(os.environ)
    os.environ.update(env)
    try:
        yield
    finally:
        os.environ.clear()
        os.environ.update(saved)


def apply(work, env, patch, flags=()):
    proc = sp.run(["git", "apply", "--index", *flags, "-"], cwd=work, env=env, input=patch, capture_output=True)
    if proc.returncode:
        raise Unavailable("patch does not apply: " + proc.stderr.decode().strip().replace("\n", "; "))


def patched_paths(patch, flags=(), cwd=None):
    # Run outside the repository. Inside it, git prefixes the paths with the current subdirectory.
    out = sp.run(["git", "apply", "--numstat", *flags, "-"], cwd=cwd, input=patch, stdout=sp.PIPE, check=True).stdout
    return [line.split("\t", 2)[2] for line in out.decode().splitlines()]


def patch_bytes(case, kind, arm="combined"):
    """Registered patch, else the draft. A draft can name a base-arm variant."""
    path, flags = PATCHES.get(case, {}).get(kind, (None, ()))
    if path is None:
        drafts = [HERE / "drafts" / f"{case}.{kind}.{arm}.patch", HERE / "drafts" / f"{case}.{kind}.patch"]
        draft = next((d for d in drafts if d.exists()), None)
        if draft is None:
            return None, None, ()
        path = draft.relative_to(REGISTRATION).as_posix()
    return path, (REGISTRATION / path).read_bytes(), flags


INVENTORY = "web-console/source-inventory.json"


def refresh_inventory(work, changed):
    """Record the new hash of every inventoried Web source the cell's patches changed.

    `pnpm build` checks each `local_sha256` (scripts/provenance.ts), so the
    developer who made the change would have updated it in the same commit.
    Only the hash is rewritten, in place, so the rest of the file is unchanged.
    """
    path = work / INVENTORY
    if not path.exists():
        return {}
    text = path.read_text()
    data = json.loads(text)
    updated = {}
    for entry in data["files"]:
        if entry["destination"] not in changed:
            continue
        source = work / entry["destination"]
        if not source.exists():
            raise Unavailable(f"{entry['destination']} is inventoried but a patch deletes it")
        new = sha256(source.read_bytes())
        if new == entry["local_sha256"]:
            continue
        old = f'"local_sha256": "{entry["local_sha256"]}"'
        if text.count(old) != 1:
            raise ValueError(f"{INVENTORY}: {entry['destination']} hash is not unique")
        text = text.replace(old, f'"local_sha256": "{new}"')
        entry["local_sha256"] = updated[entry["destination"]] = new
    if updated:
        if json.loads(text) != data:
            raise ValueError(f"{INVENTORY}: rewriting the hashes changed more than the hashes")
        path.write_text(text)
    return updated


def main_only(workflow):
    """True when a workflow's push trigger, if any, is limited to main."""
    push = re.search(r"^  push:(.*?)(?=^  \S|^\S|\Z)", workflow, re.M | re.S)
    if push is None:
        return True
    branches = re.search(r"branches:\s*(\[main\]|\n\s+- main\n)", push.group(1))
    return branches is not None and "branches-ignore" not in push.group(1)


def build(cell):
    """Return (tree, inputs) for one cell without touching any worktree."""
    inputs = {"port": PORT}
    changed = set()
    with scratch() as (work, env):
        git("read-tree", PORT, cwd=work, env=env)
        git("checkout-index", "-a", "-f", "-u", cwd=work, env=env)
        fixtures = fixture_patch()
        apply(work, env, fixtures)
        inputs["fixtures_sha256"] = sha256(fixtures)
        # Restore whole check files before the fault. Some restored files mix
        # tests with production code that a fault patch edits.
        if cell.arm == "base":
            with environment(env):
                ci_experiment.baseline(work, BASE)
            inputs["base"] = BASE
        if cell.side == "fault":
            path, data, flags = patch_bytes(cell.case, "fault", cell.arm)
            if data is None:
                raise Unavailable(f"{cell.case} has no fault patch")
            apply(work, env, data, flags)
            fault_data, flags_fault = data, flags
            changed = set(patched_paths(data, flags, work))
            inputs["fault"] = {"path": path, "sha256": sha256(data)}
        if cell.mode == "discovery":
            path, data, flags = patch_bytes(cell.case, "discovery", cell.arm)
            if data is None:
                raise Unavailable(f"{cell.case} has no discovery patch")
            # The base arm can lack a check added after the baseline. Nothing to withhold there.
            # On the combined arm every path must exist, so a broken draft path fails to apply.
            missing = [p for p in patched_paths(data, flags, work) if not (work / p).exists()] if cell.arm == "base" else []
            apply(work, env, data, (*flags, *(f"--exclude={p}" for p in missing)))
            changed |= set(patched_paths(data, flags, work)) - set(missing)
            inputs["discovery"] = {"path": path, "sha256": sha256(data), "absent": missing}
        if cell.side == "fault":
            undo = [f for f in flags_fault if f != "--reverse"] + ([] if "--reverse" in flags_fault else ["--reverse"])
            check = sp.run(["git", "apply", "--check", *undo, "-"], cwd=work, env=env, input=fault_data, capture_output=True)
            if check.returncode:
                raise ValueError(f"{cell.key}: the fault is no longer present after discovery")
        inventory = refresh_inventory(work, changed)
        if inventory:
            inputs["source_inventory"] = inventory
        shared = git("diff", "--name-only", BASE, "--", *ci_experiment.SHARED, cwd=work, env=env)
        if shared:
            raise ValueError(f"shared fixtures differ from the Gate 0 baseline: {shared}")
        workflows = work / ".github/workflows"
        text, jobs = score_workflow((workflows / "ci.yml").read_text(), cell.owners)
        # Keep the other workflows: checks read ci.yml and docs link to them.
        # None of them triggers on a score/** push.
        for path in workflows.iterdir():
            if not main_only(path.read_text()):
                raise ValueError(f"{path.name} may trigger on score branches")
        (work / WORKFLOW).write_text(text)
        inputs["jobs"] = jobs
        inputs["workflow_sha256"] = sha256(text.encode())
        git("add", "-A", cwd=work, env=env)
        return git("write-tree", cwd=work, env=env), inputs


COMMIT_ENV = {
    "GIT_AUTHOR_NAME": "rustX benchmark",
    "GIT_AUTHOR_EMAIL": "benchmark@invalid",
    "GIT_AUTHOR_DATE": "2026-12-30T00:00:00Z",
    "GIT_COMMITTER_NAME": "rustX benchmark",
    "GIT_COMMITTER_EMAIL": "benchmark@invalid",
    "GIT_COMMITTER_DATE": "2026-12-30T00:00:00Z",
}


def commit(tree, parent, message):
    return git("commit-tree", tree, "-p", parent, "-m", message, env=dict(os.environ, **COMMIT_ENV), cwd=REPO)


def rep_commit(tree, branch, rep, first=None):
    """Repetition 1 commits the tree onto the port, later repetitions add an empty child."""
    return commit(tree, first or PORT, f"test(benchmark): score {branch} rep {rep}\n\ntree {tree}")


def manifest(cells, cache=None):
    """Plan the runs. A tree first seen in manifest order owns the branch."""
    owners_of, rows = {}, []
    for cell in cells:
        row = dataclasses.asdict(cell) | {"branch": cell.branch, "key": cell.key}
        try:
            built = (cache or {}).get((cell.case, cell.arm, cell.mode, cell.side))
            tree, inputs = built if built else build(cell)
            if cache is not None:
                cache[(cell.case, cell.arm, cell.mode, cell.side)] = (tree, inputs)
        except Unavailable as error:
            rows.append(row | {"status": "unavailable", "reason": str(error).splitlines()[0][:300]})
            continue
        run = owners_of.setdefault((tree, cell.rep), cell)
        row |= {"status": "planned", "tree": tree, "inputs": inputs}
        if run is not cell:
            row |= {"status": "reused", "run": run.key, "run_branch": run.branch}
        rows.append(row)
    return {"seed": SEED, "port": PORT, "base": BASE, "cells": rows}


def push(row, remote, dry):
    """Push one planned cell's repetition and return the commit."""
    ref = f"refs/score/{row['branch'].removeprefix('score/')}"
    first = git("rev-parse", f"{ref}/rep1", cwd=REPO) if row["rep"] > 1 else None
    sha = rep_commit(row["tree"], row["branch"], row["rep"], first)
    assert git("rev-parse", f"{sha}^{{tree}}", cwd=REPO) == row["tree"]
    git("update-ref", f"{ref}/rep{row['rep']}", sha, cwd=REPO)
    if not row["branch"].startswith("score/"):
        raise ValueError("cells push only under score/")
    command = ["git", "-c", "http.proxy=socks5h://127.0.0.1:10808", "push", remote, f"{sha}:refs/heads/{row['branch']}"]
    if dry:
        print(" ".join(command))
    else:
        sp.run(command, cwd=REPO, check=True)
    return sha


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("command", choices=["plan", "push"])
    parser.add_argument("--cases", required=True, help="comma-separated registered cases")
    parser.add_argument("--modes", default=",".join(MODES))
    parser.add_argument("--reps", default="1,2")
    parser.add_argument("--out", type=Path, help="write the manifest here")
    parser.add_argument("--keys", default="", help="push only these cell keys, comma-separated")
    parser.add_argument("--remote", default="fork")
    parser.add_argument("--dry-run", action="store_true")
    args = parser.parse_args()
    cells = list(plan(args.cases.split(","), args.modes.split(","), tuple(map(int, args.reps.split(",")))))
    data = manifest(cells, cache={})
    if args.out:
        args.out.write_text(json.dumps(data, indent=2) + "\n")
    if args.command == "plan":
        for row in data["cells"]:
            print(row["key"], row["status"], row.get("tree", row.get("reason")), row.get("run", ""))
        return
    keys = set(filter(None, args.keys.split(",")))
    for row in data["cells"]:
        if row["status"] == "planned" and (not keys or row["key"] in keys):
            print(row["key"], push(row, args.remote, args.dry_run), flush=True)


if __name__ == "__main__":
    main()
