#!/usr/bin/env python3
"""Phase A machine Client measurements. Requires Linux /proc for RSS.

Build and run the authenticated v12 control first (see the ADR). This driver
uses the same binary with test-support's framed stdio entry for the prototype.
"""

import argparse
import hashlib
import json
import math
import os
from pathlib import Path
import platform
from statistics import median
import struct
import subprocess
import tempfile
import time


CANDIDATES = {"heap1000": 1000, "heap4096": 4096, "batched": 1000}
MACHINE_FIELDS = ("first_frame_ns", "rpc_ns", "scan_ns", "path_ns")
BASELINE_FIELDS = ("ready_ns", "settled_ns", "rss_kib", "peak_kib")


def command(*args):
    return subprocess.check_output(args, text=True).strip()


class Client:
    def __init__(self, argv, env=None):
        self.argv = argv
        self.env = env

    def __enter__(self):
        self.child = subprocess.Popen(
            [*self.argv, "--machine-probe-stdio"],
            stdin=subprocess.PIPE, stdout=subprocess.PIPE, env=self.env,
        )
        try:
            self.hello, _, _ = self.receive()
        except BaseException:
            self.child.kill()
            self.child.wait()
            self.child.stdin.close()
            self.child.stdout.close()
            raise
        return self

    def __exit__(self, *_):
        self.child.stdin.close()
        self.child.stdout.close()
        assert self.child.wait(timeout=10) == 0

    def send(self, method, **fields):
        message = json.dumps(dict(method=method, **fields)).encode()
        self.child.stdin.write(struct.pack(">I", len(message)) + message)
        self.child.stdin.flush()

    def receive(self):
        prefix = self.child.stdout.read(4)
        assert len(prefix) == 4, "Client closed before replying"
        (size,) = struct.unpack(">I", prefix)
        assert 0 < size <= 1024 * 1024 - 4
        payload = self.child.stdout.read(size)
        frame_at = time.perf_counter_ns()
        assert len(payload) == size
        return json.loads(payload), size + 4, frame_at

    def request(self, method, **fields):
        self.send(method, **fields)
        return self.receive()[0]

    def list(self, path, candidate="heap1000", **fields):
        started = time.perf_counter_ns()
        self.send("list", path=str(path), candidate=candidate, **fields)
        reply, size, frame_at = self.receive()
        elapsed = time.perf_counter_ns() - started
        listing = reply["Ok"]
        sample = [frame_at - started, elapsed, listing["scan_ns"], listing["path_ns"]]
        return listing, size, sample

    def memory(self):
        status = Path(f"/proc/{self.child.pid}/status").read_text().splitlines()
        stats = {line.split(":", 1)[0]: line.split()[1] for line in status if line.startswith(("VmRSS:", "VmHWM:"))}
        return {"rss_kib": int(stats["VmRSS"]), "peak_kib": int(stats["VmHWM"])}


def percentiles(values):
    values = sorted(values)
    return [round(values[math.ceil(p * len(values)) - 1] / 1000, 2) for p in (0.50, 0.99)]


def navigation(argv, root, repeats, reuse):
    paths = [root]
    for _ in range(20):
        paths.append(paths[-1] / "level")
        paths[-1].mkdir(exist_ok=True)
    repetitions = []
    for _ in range(repeats):
        layers = []
        for batch in [paths[:-1]] if reuse else [[path] for path in paths[:-1]]:
            start = time.perf_counter_ns()
            with Client(argv) as client:
                for i, path in enumerate(batch):
                    if i:
                        start = time.perf_counter_ns()
                    listing, _, _ = client.list(path)
                    assert [entry["name"] for entry in listing["entries"]] == ["level"]
                    ready = time.perf_counter_ns() - start
                    memory = client.memory()
                    layers.append([ready, ready, *memory.values()])
                settle_started = time.perf_counter_ns()
            layers[-1][1] += time.perf_counter_ns() - settle_started
        repetitions.append(layers)
    return repetitions


def navigation_summary(repetitions, starts):
    return {
        "runs": len(repetitions), "starts_per_run": starts,
        "first_ready_median_us": round(median(row[0][0] for row in repetitions) / 1000, 2),
        "later_ready_us": percentiles(layer[0] for row in repetitions for layer in row[1:]),
        "navigation_settled_median_us": round(median(sum(layer[1] for layer in row) for row in repetitions) / 1000, 2),
        "layer_ready_us": percentiles(layer[0] for row in repetitions for layer in row),
        "resident_kib_median": median(layer[2] for row in repetitions for layer in row),
        "peak_kib_max": max(layer[3] for row in repetitions for layer in row),
    }


def directory_cases(root, modules):
    directories = {"usr_lib": Path("/usr/lib"), "node_modules": modules, "proc": Path("/proc")}
    for width in (1000, 1001, 4096, 4097):
        path = root / str(width)
        path.mkdir()
        for i in reversed(range(width)):
            (path / f"dir-{i:05}").mkdir()
        directories[str(width)] = path
    links = root / "links"
    links.mkdir()
    (links / "dir").mkdir()
    (links / ".hidden").mkdir()
    (links / "file").write_text("regular")
    (links / "link").symlink_to("dir")
    (links / "broken").symlink_to("absent")
    (links / "file-link").symlink_to("file")
    directories["links"] = links
    escaped = root / "escaped"
    escaped.mkdir()
    for i in range(1000):
        (escaped / ("\x01" * 250 + f"{i:05}")).mkdir()
    directories["escaped"] = escaped
    return directories


def listing_counts(listing, size):
    return {
        "scanned": listing["scanned"], "matched": listing["matched"],
        "returned": len(listing["entries"]), "response_bytes": size,
        "truncated": listing["truncated"],
    }


def collect(client, path, candidate, samples, **fields):
    listing, size, _ = client.list(path, candidate, **fields)
    records = [client.list(path, candidate, **fields)[2] for _ in range(samples)]
    return listing, dict(listing_counts(listing, size), **client.memory(), samples=records)


def directory_experiments(argv, directories, samples):
    results = {}
    for case, path in directories.items():
        for candidate, limit in CANDIDATES.items():
            with Client(argv) as client:
                listing, observation = collect(client, path, candidate, samples)
                results[f"{case}/{candidate}"] = observation
            names = [entry["name"] for entry in listing["entries"]]
            assert names == sorted(set(names)) and len(names) <= limit
            assert listing["truncated"] == (listing["matched"] > len(names))
            if case.isdigit():
                assert listing["scanned"] == listing["matched"] == int(case)
                assert names == [f"dir-{i:05}" for i in range(min(int(case), limit))]
            if case == "escaped":
                assert listing["scanned"] == listing["matched"] == 1000
                assert 0 < len(names) < 1000 and listing["truncated"]
                assert names == ["\x01" * 250 + f"{i:05}" for i in range(len(names))]
            if case == "links":
                assert listing["entries"] == [
                    dict(name=".hidden", hidden=True, symlink=False),
                    dict(name="dir", hidden=False, symlink=False),
                    dict(name="link", hidden=False, symlink=True),
                ]
    for candidate in CANDIDATES:
        path = directories["4097"]
        with Client(argv) as client:
            listing, observation = collect(client, path, candidate, samples, filter="DIR-04096")
        assert listing["entries"] == [dict(name="dir-04096", hidden=False, symlink=False)]
        assert not listing["truncated"]
        results[f"4097_filtered/{candidate}"] = observation
    return results


def path_experiments(argv, fixture_root, directories, samples):
    identity = fixture_root.stat()
    root = {"path": str(fixture_root), "device": identity.st_dev, "inode": identity.st_ino}
    variants = {"absolute": {}, "canonicalize": {"canonicalize": True},
                "root_inode": {"root": root}, "both": {"canonicalize": True, "root": root}}
    link = fixture_root / "link"
    link.symlink_to(directories["links"])
    results = {}
    for case, path in [("link", link), ("4097", directories["4097"])]:
        with Client(argv) as client:
            observations = {}
            for name, variant in variants.items():
                listing, size, _ = client.list(path, **variant)
                observations[name] = dict(listing_counts(listing, size), samples=[])
            for i in range(samples):
                order = list(variants)
                offset = i % len(order)
                for name in order[offset:] + order[:offset]:
                    _, _, sample = client.list(path, **variants[name])
                    observations[name]["samples"].append(sample)
            assert len({result["returned"] for result in observations.values()}) == 1
            results.update({f"{case}/{name}": result for name, result in observations.items()})
            assert client.request("list", path=str(path), candidate="heap1000",
                                  root=dict(root, inode=0)) == {"Err": "stale_root"}
    return results


def workspace_probe(argv, root):
    a, b = root / "a", root / "b"
    for workspace in (a, b):
        (workspace / ".agents").mkdir(parents=True)
        (workspace / "rustx.toml").write_text(f'label = "{workspace.name}"\n')
        (workspace / ".agents" / "marker").write_text(workspace.name)
    with Client(argv) as client:
        # Pipeline A and B on the same input stream, then verify ordered ownership.
        for workspace in (a, b):
            client.send("read", path=str(workspace / "rustx.toml"))
            client.send("read", path=str(workspace / ".agents" / "marker"))
            client.send("mkdir", parent=str(workspace), name=f"created-{workspace.name}")
        assertions = 0
        for workspace in (a, b):
            assert client.receive()[0] == {"Ok": f'label = "{workspace.name}"\n'}
            assert client.receive()[0] == {"Ok": workspace.name}
            assert client.receive()[0] == {"Ok": str(workspace / f"created-{workspace.name}")}
            assertions += 3
        for workspace in (a, b):
            listing, _, _ = client.list(workspace)
            assert [entry["name"] for entry in listing["entries"]] == [".agents", f"created-{workspace.name}"]
            assertions += 1
        assert client.request("mkdir", parent=str(a), name="created-a") == {"Err": "already_exists"}
        assert client.request("mkdir", parent=str(a / "missing"), name="too-deep") == {"Err": "not_found"}
    return {"passed_assertions": assertions + 2, "client_starts": 1, "session_ownership_and_backpressure": "not yet measured"}


def container_client(argv, image, uid, *, mount=None):
    runner = ["docker", "run", "--rm", "-i", "--pull=never", "--network=none",
              "--user", str(uid), "--mount", f"type=bind,src={argv[0]},dst=/probe,readonly"]
    if mount:
        runner.extend(["--mount", mount])
    return [*runner, "--entrypoint", "env", image, "-u", "HOME", "/probe"]


def remote_fs_probe(argv, directory, container_image):
    result = {"web_loop": "not yet measured: Web registration and remote routing require phases B–D"}
    if not container_image:
        return result
    decoy = directory / "same-absolute-path"
    remote = directory / "physical-client-directory"
    decoy.mkdir()
    remote.mkdir()
    (decoy / "server-only").mkdir()
    (remote / "client-only").mkdir()
    (decoy / "rustx.toml").write_text("server decoy\n")
    (remote / "rustx.toml").write_text("client file\n")
    mount = f"type=bind,src={remote},dst={decoy}"
    with Client(container_client(argv, container_image, 0, mount=mount)) as client:
        listing, _, _ = client.list(decoy)
        assert [entry["name"] for entry in listing["entries"]] == ["client-only"]
        assert client.request("read", path=str(decoy / "rustx.toml")) == {"Ok": "client file\n"}
        assert client.request("mkdir", parent=str(decoy), name="created") == {"Ok": str(decoy / "created")}
        listing, _, _ = client.list(decoy / "created")
        assert not listing["entries"] and not listing["truncated"]
    assert (remote / "created").is_dir() and not (decoy / "created").exists()
    assert (decoy / "rustx.toml").read_text() == "server decoy\n"
    result["isolated_stdio_probe"] = {"passed_assertions": 6, "client_starts": 1}
    return result


def home_probe(argv, directory, container_image):
    home = directory / "relocated"
    home.mkdir()
    alias = directory / "alias"
    alias.symlink_to(home)
    user_root = directory / "official-user-tree"
    user_root.mkdir()
    (home / "rustx").symlink_to(user_root)
    results = {}
    for case, path in [("relocated", home), ("home_alias", alias)]:
        with Client(argv, dict(os.environ, HOME=str(path))) as client:
            assert Path(client.hello["home"]) == path
            assert Path(client.hello["cwd"]) == Path.cwd()
            assert client.hello["roots"] == ["/"]
            parent = Path(client.hello["user_root"]).parent
            assert parent == user_root.parent and parent != path
            results[case] = {"expected_home": str(path), "actual_home": client.hello["home"], "user_root_parent": str(parent)}
    if container_image:
        for uid, expected in [(0, "/root"), (65534, "/nonexistent")]:
            with Client(container_client(argv, container_image, uid)) as client:
                actual = client.hello["home"]
                parent = str(Path(client.hello["user_root"]).parent)
                assert actual == parent == expected
                results[f"container_uid_{uid}"] = {"expected_home": expected, "actual_home": actual, "user_root_parent": parent}
    return results


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--baseline", type=Path, required=True)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--node-modules", type=Path, default=Path("web-console/node_modules"))
    parser.add_argument("--container-image")
    parser.add_argument("--samples", type=int, default=120)
    parser.add_argument("--navigation-runs", type=int, default=12)
    args = parser.parse_args()
    assert args.samples > 0 and args.navigation_runs > 0
    argv = [str(args.binary.resolve(strict=True))]
    baseline = json.loads(args.baseline.read_text())
    navigation_data = {name: [[[layer[field] for field in BASELINE_FIELDS] for layer in row] for row in runs]
                       for name, runs in baseline.items()}
    with tempfile.TemporaryDirectory(prefix="rustx-machine-", dir="/var/tmp") as temp:
        root = Path(temp)
        fixtures = directory_cases(root, args.node_modules.resolve(strict=True))
        nav = root / "navigation"
        nav.mkdir()
        navigation_data["prototype_reuse"] = navigation(argv, nav, args.navigation_runs, True)
        navigation_data["prototype_fresh"] = navigation(argv, nav, args.navigation_runs, False)
        listings = directory_experiments(argv, fixtures, args.samples)
        paths = path_experiments(argv, root, fixtures, max(200, args.samples))
        workspaces = workspace_probe(argv, root)
        remote = remote_fs_probe(argv, root, args.container_image)
        home = home_probe(argv, root, args.container_image)
    hasher = hashlib.sha256()
    with args.binary.open("rb") as executable:
        hasher = hashlib.file_digest(executable, "sha256")
    meta = {"source_head": command("git", "rev-parse", "HEAD"), "binary_sha256": hasher.hexdigest(),
            "uname": platform.platform(), "python": platform.python_version(), "rustc": command("rustc", "-V"),
            "node_modules": str(fixtures["node_modules"]), "container_image": args.container_image,
            "nav_fields": BASELINE_FIELDS, "directory_sample_fields": MACHINE_FIELDS}
    data = {"environment": meta, "E1": navigation_data, "E2": listings, "E3": paths,
            "E4": workspaces, "E5": remote, "E6": home}
    with args.out.open("w") as out:
        # One compact record per case. Preserve individual samples while keeping the evidence diff navigable.
        out.write("{\n")
        for index, (key, value) in enumerate(data.items()):
            if index:
                out.write(",\n")
            out.write(f"  {json.dumps(key)}: ")
            if isinstance(value, dict):
                out.write("{\n" + ",\n".join(f"    {json.dumps(case)}: {json.dumps(result, separators=(',', ':'))}" for case, result in value.items()) + "\n  }")
            else:
                out.write(json.dumps(value))
        out.write("\n}\n")
    for name, repetitions in navigation_data.items():
        print("E1", name, navigation_summary(repetitions, 1 if name.endswith("reuse") else 20))
    for number, group in [(2, listings), (3, paths)]:
        for case, observation in group.items():
            summary = {name: percentiles(sample[i] for sample in observation["samples"]) for i, name in enumerate(MACHINE_FIELDS)}
            counts = {name: value for name, value in observation.items() if name != "samples"}
            print(f"E{number}", case, counts, "P50/P99 µs", summary)
    print("E4", workspaces)
    print("E5", data["E5"])
    print("E6", home)


if __name__ == "__main__":
    main()
