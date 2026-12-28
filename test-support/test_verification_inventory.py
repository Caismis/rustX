import json
import tempfile
import unittest
from pathlib import Path

from verification_inventory import BASE, browser, rust


class InventoryTests(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)

    def save(self, name, data):
        path = self.root / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(json.dumps(data))

    def test_rust_ignored_is_discovered_and_wrong_execution_is_rejected(self):
        key = "out/provider-123::check"
        self.save("rust-contracts-inventory/contracts-inventory/inventory.json", {
            "manifest": {"git_head": BASE},
            "harnesses": {"out/provider-123": {"runnable": ["check"], "ignored": ["later"]}},
            "runnable": [key], "shards": [[key]],
        })
        path = "rust-contracts-shard-0/report.json"
        self.save(path, {"shard": 0, "results": {key: "ok"}})
        self.assertEqual(rust(self.root, "contracts"), {"provider": (2, 1, 1)})
        self.save(path, {"shard": 0, "results": {"out/provider-123::later": "ok"}})
        with self.assertRaises(ValueError):
            rust(self.root, "contracts")

    def test_browser_project_identity_skips_and_incomplete_evidence(self):
        path = "browser-inventory/browser-inventory.json"
        inventory = {
            "commit": BASE, "selection": "full", "discovered": 2,
            "tests": [{"id": f"id@{p}", "file": "a.spec.ts"} for p in ("a", "b")],
        }
        self.save(path, inventory)
        tests = [{"projectName": p, "results": [{"status": status}]}
                 for p, status in [("a", "passed"), ("b", "skipped")]]
        spec = {"file": "a.spec.ts", "id": "id", "tests": tests}
        report = {"suites": [{"suites": [{"specs": [spec]}]}]}
        output = "web-console-browser-report/report.json"
        self.save(output, report)
        self.assertEqual(browser(self.root), {"a.spec.ts": (2, 1, 1)})
        self.save(path, dict(inventory, commit="other"))
        with self.assertRaises(ValueError):
            browser(self.root)
        self.save(path, inventory)
        for incomplete in (tests[:1], [tests[0], tests[0]]):
            spec["tests"] = incomplete
            self.save(output, report)
            with self.assertRaises(ValueError):
                browser(self.root)
