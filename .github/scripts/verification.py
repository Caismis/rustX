"""FAST and FULL verification profiles for CI (see tests/README.md).

`plan` decides, from the event and the pull request's changed files, which
profile runs and which jobs it selects; every gated job in ci.yml runs only
when `run[<job id>]` is true, so this module is the single owner of job
selection. `gate` is the one verdict branch protection should require: it
passes only when every selected job succeeded, nothing unselected ran, a
high-risk change was verified by FULL, and the verified pull request head is
still the current one.
"""

import json
import os
import re
import subprocess
import sys
import urllib.request

# Risk is an explicit allowlist. Only the paths below are low risk: changes
# that cannot alter runtime, persistence, Source, recovery, authorization,
# admission, transport, connection or client ownership, CI, test
# infrastructure or build semantics. Everything else, including every path
# no rule names, is high risk and needs FULL on the exact head before merge.
#
# Documentation that no build, test or runtime reads. Markdown elsewhere is
# not assumed inert: examples/local-runtime holds Agent, Skill and Workflow
# definitions written in Markdown.
DOCUMENTATION = ("*.md", "docs/**", "web-console/*.md", "tui/*.md", "tests/README.md", "LICENSE")
# Web presentation: what a screenshot reference can show changing.
PRESENTATION = (
    # The presentation layer. scripts/provenance.ts fails the Web check if a
    # file here imports a client, protocol, binding, storage, fetch or
    # WebSocket authority, so it can only render what it is given.
    "web-console/src/presentation/**",
    # Pure translations and stylesheets.
    "web-console/src/locale/dictionaries/*.ts",
    "web-console/src/**.css",
    "web-console/public/**",
)
# Leaf tests. Each runs in FAST when added or edited: the Web and TUI unit
# suites run whole, and a changed browser spec or screenshot reference selects
# that spec (browser_selection below). Removing or renaming one can drop
# mandatory coverage that FAST, which only runs what exists, cannot notice, so
# that is high risk (risk_reasons). Shared fixtures and helpers are test
# infrastructure and stay high risk.
LEAF_TESTS = (
    "web-console/test/*.test.ts",
    "web-console/test/*.test.tsx",
    "web-console/test/e2e/*.spec.ts",
    "web-console/test/e2e/*.spec.ts-snapshots/**",
    "tui/test/*.test.ts",
)
LOW_RISK = DOCUMENTATION + PRESENTATION + LEAF_TESTS
# GitHub's pull request file statuses. Any other value, or none, is
# unreadable metadata and high risk.
STATUSES = ("added", "modified", "removed", "renamed", "copied", "changed", "unchanged")
# The statuses that keep every existing test where it was.
TEST_PRESERVING = ("added", "modified")
# Which suites a changed path affects. Documentation is low risk but not
# inert: the `contracts` test target (tests/contracts/documentation.rs and
# runtime_examples.rs) reads the top-level, docs/, Web and TUI Markdown, so a
# change there selects the documentation contracts. Other documentation
# selects only the always-on jobs; any other path in no surface affects every
# suite.
SURFACES = {
    "documentation": ("*.md", "docs/**", "web-console/*.md", "tui/*.md"),
    "rust": ("src/**", "tests/**", "examples/**", "benches/**", "build.rs", "Cargo.toml",
             "Cargo.lock", "rust-toolchain.toml", "schemas/**", "test-support/**", "crates/**"),
    "protocol": ("protocol/**",),
    "web": ("web-console/**", "crates/process-supervisor/src/interactive_supervisor.rs", "crates/process-supervisor/src/supervised_unit.rs"),
    "tui": ("tui/**",),
    "dev": ("dev/**",),
}


def glob(pattern):
    """A path glob: `**` spans directories, `*` and `?` stay within one."""
    parts = re.split(r"(\*\*|\*|\?)", pattern)
    tokens = {"**": ".*", "*": "[^/]*", "?": "[^/]"}
    return re.compile("".join(tokens.get(part, re.escape(part)) for part in parts) + r"\Z")


def matches(path, patterns):
    return any(glob(pattern).match(path) for pattern in patterns)


def risk_of(path):
    """`low` only for an allowlisted path; anything else, unknown paths
    included, is `high`."""
    return "low" if matches(path, LOW_RISK) else "high"


def surfaces_of(path):
    if matches(path, DOCUMENTATION):
        return {"documentation"} if matches(path, SURFACES["documentation"]) else set()
    # CI definitions and unknown paths affect every suite.
    return {name for name, patterns in SURFACES.items() if matches(path, patterns)} or set(SURFACES)


def paths_of(changes):
    """Every path the changes touch: a rename or copy contributes both names."""
    return sorted({path for change in changes for path in (change["path"], change.get("previous")) if path})


def risk_reasons(change):
    """Why one changed file is high risk (empty = low risk)."""
    status, path = change.get("status"), change["path"]
    paths = [path] + ([change["previous"]] if change.get("previous") else [])
    reasons = [f"{name}: high risk" for name in paths if risk_of(name) == "high"]
    if status not in TEST_PRESERVING and any(matches(name, LEAF_TESTS) for name in paths):
        reasons.append(f"{path}: test {status}" + (f" from {change['previous']}" if change.get("previous") else "")
                       + "; removing or renaming a test can drop mandatory coverage")
    return reasons


def valid_path(path):
    return (isinstance(path, str) and bool(path.strip()) and "\0" not in path
            and all(part not in ("", ".", "..") for part in path.split("/")))


def unreadable(reason):
    return {"risk": "high", "surfaces": sorted(SURFACES), "reasons": [reason], "incomplete": True}


def classify(changes):
    """Risk, affected surfaces and the reasons, for a pull request's changes:
    each {"path", "status", "previous"?} as GitHub lists it."""
    if not isinstance(changes, list) or not changes or len(changes) >= LISTED_FILES_LIMIT:
        return unreadable("no complete changed paths could be read")
    seen = set()
    for change in changes:
        if not isinstance(change, dict) or not valid_path(change.get("path")):
            return unreadable("invalid changed path")
        status, path = change.get("status"), change["path"]
        if path in seen:
            return unreadable("duplicate changed path")
        seen.add(path)
        if status not in STATUSES:
            return unreadable(f"{path}: unknown change status {status!r}")
        if status in ("renamed", "copied"):
            if not valid_path(change.get("previous")):
                return unreadable(f"{path}: {status} without its original path")
        elif "previous" in change:
            return unreadable(f"{path}: unexpected original path")
    reasons = [reason for change in changes for reason in risk_reasons(change)]
    surfaces = set().union(*(surfaces_of(path) for path in paths_of(changes)))
    return {"risk": "high" if reasons else "low", "surfaces": sorted(surfaces), "reasons": reasons}


NATIVE_STEP = (
    ".github/workflows/ci.yml", ".github/scripts/verification.py", ".github/actions/browser-inputs/**",
    "web-console/package.json", "web-console/pnpm-lock.yaml", "web-console/pnpm-workspace.yaml",
    "tui/package.json", "tui/pnpm-lock.yaml", "tui/pnpm-workspace.yaml",
    "web-console/vite.config.ts", "web-console/test/workbench.vite.config.ts",
    "web-console/scripts/browser-artifact.ts",
    "web-console/host/step-native/**", "web-console/host/step-preview.ts",
    "web-console/host/workspace-preview.ts", "web-console/host/workspaces.ts", "web-console/host/http.ts",
    "web-console/host/workbench.ts", "web-console/host/workspace-fs/**",
    "web-console/shared/file-preview.ts", "web-console/src/client/geometry-source.ts",
    "web-console/src/client/preview-content.ts", "web-console/src/workspaces/http-host.ts",
    "web-console/src/app/components/Workbench*.tsx", "web-console/src/app/components/workbench-documents/**",
    "web-console/src/app/components/documents/GeometryDocument.tsx", "web-console/src/app/components/documents/geometry/**",
    "web-console/test/native-step-preview.test.ts", "web-console/test/geometry-step-fixtures.ts",
    "web-console/test/fixtures/geometry/**", "web-console/playwright.config.ts", "web-console/scripts/browser-tests.sh",
    "web-console/test/e2e/native-step.spec.ts", "web-console/test/e2e/workbench-host.ts",
    "web-console/vendor/occt-import-js/**",
)


def selected_jobs(profile, surfaces, native_step=True):
    full = profile == "full"
    s = set(surfaces)
    return {
        "quality": full,
        # FULL's rust-contracts lane already runs the `contracts` target.
        "documentation-contracts": not full and "documentation" in s,
        "rust-contracts": full,
        "rust-contracts-shard": full,
        "rust-contracts-report": full,
        "rust-contracts-post": full,
        "rust-boundaries": full,
        "rust-boundaries-shard": full,
        "rust-boundaries-report": full,
        # macOS lanes are suspended for now: the two free macos-15 slots make
        # them the longest pole of every run (51m+ of irreducible native
        # compile each), and the owner has deferred macOS verification. The
        # job definitions stay in ci.yml; re-enable by restoring these keys.
        "rust-platform-core": False,
        "rust-platform-boundaries": False,
        "tui": full or "tui" in s,
        "app-server-protocol": full,
        "desktop-macos": False,
        "browser-prepare": native_step or full or "web" in s,
        "web-client": full or "web" in s,
        "native-step": native_step,
        "browser-shard": full or "web" in s,
        "browser-report": full or "web" in s,
    }


# Jobs every run requires besides the selected ones.
ALWAYS = ("notifications",)
FULL_JOBS = tuple(job for job, selected in selected_jobs("full", SURFACES).items() if selected)


# Browser acceptance uses two selections over one discovered inventory
# (web-console/scripts/browser-shards.ts). FULL runs every discovered test in six
# shards. FAST runs smoke tests and every test of a changed spec, including specs
# whose screenshot references changed, in one shard. Web presentation changes add
# the presentation contracts and use two shards: every spec holding screenshot
# references and every test tagged @presentation. These fixture matrices cover
# native workflows run in one locale, theme and width only (tests/README.md,
# the replacement ledger).
BROWSER_SPEC = "web-console/test/e2e/"


def browser_selection(profile, changes):
    if profile == "full":
        return {"selection": "full", "shards": [1, 2, 3, 4, 5, 6], "specs": [], "presentation": False}
    specs = set()
    # A spec's current name; a removed spec has none to run (and its removal
    # is high risk, so FAST cannot verify it).
    for change in changes:
        if change.get("status") != "removed" and change["path"].startswith(BROWSER_SPEC):
            name = change["path"][len(BROWSER_SPEC):].split("/")[0]
            if name.endswith(".spec.ts-snapshots"):
                name = name[: -len("-snapshots")]
            if name.endswith(".spec.ts"):
                specs.add(name)
    presentation = any(matches(path, PRESENTATION) for path in paths_of(changes))
    return {"selection": "fast", "shards": [1, 2] if presentation else [1], "specs": sorted(specs),
            "presentation": presentation}


def plan(event_name, changes):
    if event_name == "pull_request":
        classified = classify(changes)
    else:
        classified = unreadable(f"{event_name} runs FULL")
    profile = "full" if classified["risk"] == "high" else "fast"
    paths = [] if classified.pop("incomplete", False) else paths_of(changes)
    native = not paths or any(matches(path, NATIVE_STEP) for path in paths)
    return {**classified, "profile": profile, "native_step": native,
            "run": selected_jobs(profile, classified["surfaces"], native),
            "browser": browser_selection(profile, changes)}


def valid_plan(planned):
    if not isinstance(planned, dict):
        return False
    profile, surfaces = planned.get("profile"), planned.get("surfaces")
    native = planned.get("native_step")
    browser = planned.get("browser")
    return (isinstance(browser, dict) and browser.get("selection") == profile
            and profile in ("fast", "full") and planned.get("risk") in ("low", "high")
            and isinstance(surfaces, list) and all(isinstance(s, str) and s in SURFACES for s in surfaces)
            and isinstance(native, bool) and isinstance(planned.get("reasons"), list)
            and all(isinstance(r, str) for r in planned["reasons"])
            and planned.get("run") == selected_jobs(profile, surfaces, native)
            and all(isinstance(flag, bool) for flag in planned["run"].values()))


def git_tree(commit):
    """Tree OID for `commit`, or None when the object is missing."""
    result = subprocess.run(
        ["git", "rev-parse", f"{commit}^{{tree}}"],
        check=False,
        capture_output=True,
        text=True,
    )
    return result.stdout.strip() if result.returncode == 0 else None


def same_git_tree(left, right):
    """True when both commits resolve and share one tree OID."""
    left_tree, right_tree = git_tree(left), git_tree(right)
    return bool(left_tree) and left_tree == right_tree


def merge_tree(left, right):
    """Tree OID of `git merge-tree --write-tree left right`, or None on failure.

    Uses the real merge machinery so identical input trees with different
    histories (for example a commit that reverts to the base tree) cannot
    fake equivalence with the declared base+head integration.
    """
    result = subprocess.run(
        ["git", "merge-tree", "--write-tree", left, right],
        check=False,
        capture_output=True,
        text=True,
    )
    if result.returncode != 0:
        return None
    tree = result.stdout.strip().splitlines()[0].strip() if result.stdout.strip() else ""
    return tree or None


def tested_merge_matches(tested, tested_head, same_tree=same_git_tree, merge_tree_fn=merge_tree,
                         tree_of=git_tree):
    """True when the Actions merge commit verifies this PR's base and head.

    Ordinary PRs have parents `[base, head]`. GitHub stacked PRs nest: the
    merge commit's second parent is still head, and the first parent is an
    intermediate stack merge. Matching first-parent trees is not enough —
    the tested merge tree must equal the independent base+head integration.
    """
    parents = tested["parents"]
    base = tested["base"]
    if parents == [base, tested_head]:
        return True
    if len(parents) != 2 or parents[1] != tested_head:
        return False
    if not same_tree(base, parents[0]):
        return False
    expected = merge_tree_fn(base, tested_head)
    actual = tree_of(tested["merge"])
    return bool(expected) and expected == actual


def gate(planned, results, tested_head, current_head, tested=None, same_tree=same_git_tree,
         merge_tree_fn=merge_tree, tree_of=git_tree):
    """Merge verdict: the reasons this run cannot verify its head (empty = pass).

    `results` maps a job id to its GitHub result (success, failure,
    cancelled, skipped); `tested_head` is the pull request head this run's
    event named and `current_head` the pull request's head now (both None
    outside pull requests). `tested` describes the synthetic merge commit a
    pull request run checked out: {"merge", "parents", "base"}; its parents
    must join the event's base and head (directly, or via a GitHub stack
    merge that keeps head as the second parent and whose merge tree equals
    the independent base+head integration).
    """
    if not valid_plan(planned):
        return ["missing or invalid verification plan"]
    errors = [f"{job}: required by every run but {results.get(job) or 'missing'}"
              for job in ALWAYS if results.get(job) != "success"]
    for job in results.keys() - planned["run"].keys() - set(ALWAYS) - {"plan"}:
        errors.append(f"unexpected job {job}")
    for job, selected in planned["run"].items():
        result = results.get(job)
        if selected and result != "success":
            errors.append(f"{job}: selected for {planned['profile'].upper()} but {result or 'missing'}")
        if not selected and result not in (None, "skipped"):
            errors.append(f"{job}: not selected for {planned['profile'].upper()} but {result}")
    if planned["risk"] == "high" and planned["profile"] != "full":
        errors.append(
            "high-risk change verified only by FAST; FULL is required on the exact head "
            "before merge: " + "; ".join(planned["reasons"][:5])
        )
    if tested is not None and not tested_merge_matches(
            tested, tested_head, same_tree=same_tree, merge_tree_fn=merge_tree_fn, tree_of=tree_of):
        errors.append(f"the tested merge commit {tested['merge']} joins {tested['parents']}, "
                      f"not base {tested['base']} and head {tested_head}")
    if tested_head != current_head:
        errors.append(f"this run verified {tested_head}, but the pull request head is now {current_head}: superseded")
    return errors


def github(path):
    request = urllib.request.Request(
        f"{os.environ['GITHUB_API_URL']}/repos/{os.environ['GITHUB_REPOSITORY']}/{path}",
        headers={"Authorization": f"Bearer {os.environ['GITHUB_TOKEN']}", "Accept": "application/vnd.github+json"},
    )
    with urllib.request.urlopen(request, timeout=20) as response:
        return json.load(response)


# GitHub lists at most this many files of a pull request.
LISTED_FILES_LIMIT = 3000


def changed_files(number):
    """Every file the pull request changes, with GitHub's status and, for a
    rename or copy, its original path; or none when the listing may be
    truncated or an entry names no path: an unreadable diff is classified as
    high risk affecting every surface."""
    changes, page = [], 1
    while True:
        files = github(f"pulls/{number}/files?per_page=100&page={page}")
        if not isinstance(files, list) or len(files) > 100 or len(changes) + len(files) >= LISTED_FILES_LIMIT:
            return []
        for item in files:
            if not isinstance(item, dict) or not valid_path(item.get("filename")):
                return []
            changes.append({"path": item["filename"], "status": item.get("status"),
                            **({"previous": item["previous_filename"]} if "previous_filename" in item else {})})
        if len(files) < 100:
            return changes
        page += 1


def comparison(pull):
    return {"head": pull["head"]["sha"], "base": pull["base"]["sha"], "ref": pull["base"]["ref"]}


def current_comparison(pull):
    current = comparison(github(f"pulls/{pull['number']}"))
    expected = comparison(pull)
    if current != expected:
        message = f"superseded PR comparison: expected {expected}, found {current}"
        if current["ref"] == expected["ref"] and current["base"] != expected["base"]:
            message += (". The base branch advanced. Update the PR branch from its base "
                        "(Update branch or merge/rebase and push) to trigger a fresh check. "
                        "Rerunning this workflow keeps the old merge candidate.")
        summary(f"### Verification superseded\n\n{message}")
        sys.exit(f"::error::{message}")
    return current


def pull_plan(pull):
    # The files endpoint follows the live PR. Check both sides of pagination
    # so a retarget or push cannot silently change the comparison we classify.
    expected = current_comparison(pull)
    changes = changed_files(pull["number"])
    current_comparison(pull)
    if len(changes) != pull.get("changed_files", len(changes)):
        changes = []
    return {**plan("pull_request", changes), "comparison": expected}


def check_comparison(planned, pull):
    if planned.get("comparison") != comparison(pull):
        sys.exit("::error::verification plan belongs to a different PR comparison")
    return current_comparison(pull)


def output(name, value):
    with open(os.environ["GITHUB_OUTPUT"], "a", encoding="utf-8") as stream:
        stream.write(f"{name}={value}\n")


def summary(text):
    if os.environ.get("GITHUB_STEP_SUMMARY"):
        with open(os.environ["GITHUB_STEP_SUMMARY"], "a", encoding="utf-8") as stream:
            stream.write(text + "\n")


def main(command):
    with open(os.environ["GITHUB_EVENT_PATH"], encoding="utf-8") as stream:
        event = json.load(stream)
    pull = event.get("pull_request")
    if command == "plan":
        event_name = os.environ["GITHUB_EVENT_NAME"]
        planned = pull_plan(pull) if event_name == "pull_request" else plan(event_name, [])
        head = pull["head"]["sha"] if pull else os.environ["GITHUB_SHA"]
        selected = [job for job, enabled in planned["run"].items() if enabled]
        planned["reasons"] = [reason[:500] for reason in planned["reasons"][:20]]
        output("plan", json.dumps(planned, separators=(",", ":")))
        output("run", json.dumps(planned["run"], separators=(",", ":")))
        output("browser", json.dumps(planned["browser"], separators=(",", ":")))
        summary(f"### {planned['profile'].upper()} verification, {planned['risk']} risk\n\n"
                f"Head: `{head}`\n\nJobs: {', '.join((*ALWAYS, *selected))}\n\n"
                f"Surfaces: {', '.join(planned['surfaces']) or 'none'}\n\n"
                + "\n".join(f"- {reason}" for reason in planned["reasons"][:20]))
        print(json.dumps(planned, indent=2))
    elif command == "gate":
        try:
            planned = json.loads(os.environ.get("PLAN", ""))
        except ValueError:
            planned = None
        if not valid_plan(planned):
            summary("### Merge verification failed — missing or invalid verification plan")
            sys.exit("::error::missing or invalid verification plan")
        results = {job: need["result"] for job, need in json.loads(os.environ["NEEDS"]).items()}
        if results.get("plan") != "success":
            sys.exit("::error::verification plan job failed")
        head = pull["head"]["sha"] if pull else None
        current = check_comparison(planned, pull)["head"] if pull else None
        merge = None
        if pull:
            parents = subprocess.run(["git", "rev-list", "--parents", "-n", "1", "HEAD"], check=True,
                                     capture_output=True, text=True).stdout.split()
            merge = {"merge": parents[0], "parents": parents[1:], "base": pull["base"]["sha"]}
        errors = gate(planned, results, head, current, merge)
        identity = (f"PR head `{head}`, base `{merge['base']}`, tested merge `{merge['merge']}`"
                    if merge else f"commit `{os.environ['GITHUB_SHA']}`")
        summary(f"### Merge verification: {'FAILED' if errors else 'passed'} ({planned['profile'].upper()}, {planned['risk']} risk)\n\n"
                + identity + "\n\n" + "\n".join(f"- {error}" for error in errors))
        for error in errors:
            print(f"::error::{error}")
        if errors:
            sys.exit(1)
        print(f"{planned['profile'].upper()} verification holds for {identity}")
    else:
        sys.exit("usage: verification.py plan|gate")


if __name__ == "__main__":
    main(sys.argv[1] if len(sys.argv) > 1 else "")
