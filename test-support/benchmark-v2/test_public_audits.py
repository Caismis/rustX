import gzip
import json
import unittest
from pathlib import Path
from unittest.mock import Mock, patch

import audit_tui
import qualification

HERE = Path(__file__).resolve().parent


class PublicAudits(unittest.TestCase):
    def test_web_inventory(self):
        cases = {row["case"]: row for row in qualification.rows("public.tsv")}
        path = HERE / "web/results/runs.jsonl"
        for cell, change in [
            ("web-fault", "skip control"),
            ("web-clean", "skip witness"),
            ("feed-fixed", "missing"),
            ("feed-affected", "extra"),
            ("feed-clean", "typo"),
        ]:
            with self.subTest(cell=cell), self.assertRaisesRegex(SystemExit, cell):
                runs = list(map(json.loads, path.read_text().splitlines()))
                tests = next(r["tests"] for r in runs if r["cell"] == cell)
                control = next(iter(tests))
                if change == "missing":
                    del tests[control]
                elif change == "extra":
                    tests["unexpected"] = "passed"
                elif change == "typo":
                    tests[control] = "passsed"
                elif change == "skip witness":
                    tests["retry C reaches the wire with 2 outstanding releases"] = "skipped"
                else:
                    tests[control] = "skipped"
                read = Path.read_text
                with patch.object(Path, "read_text", lambda p: "\n".join(map(json.dumps, runs)) if p == path else read(p)):
                    qualification.check_web(cases)

    def test_tui_failures(self):
        for change in (
            "extra assertion", "changed assertion", "wrong timeout", "wrong type", "wrong diagnostic", "skip witness"
        ):
            reason = "incomplete or changed inventory" if change == "skip witness" else "unclassified"
            with self.subTest(change=change), self.assertRaisesRegex(SystemExit, reason):
                data = json.loads(gzip.decompress((HERE / "tui/trials.json.gz").read_bytes()))
                for run in data["runs"]:
                    checks = run["checks"]
                    if change == "skip witness":
                        for c in checks:
                            if c[1] == "never claims the previous configuration was kept for an uncertain commit":
                                c[2:] = ["skipped", None, None]
                            elif c[1] == "Session configuration status":
                                c[2:] = ["passed", None, None]
                        if run["case"] == "uncertain":
                            run["exit"] = 0
                    elif run["case"] == "draft" and run["exit"]:
                        other = next(c for c in checks if c[0] == "test/startup.test.ts" and c[2] == "passed")
                        timeout = next(c for c in checks if c[4] == "testTimeoutFailure")
                        if change == "extra assertion":
                            other[2:] = ["failed", "unrelated", "testCodeFailure"]
                        elif change == "changed assertion":
                            next(c for c in checks if c[1] == "structured reconnect draft: held Attach, empty tail")[3] = "unrelated"
                        elif change == "wrong timeout":
                            other[2:], timeout[2:] = timeout[2:], other[2:]
                        elif change == "wrong type":
                            timeout[4] = "testCodeFailure"
                        else:
                            timeout[3] = "test timed out after 3000ms"
                        break
                archive = Mock()
                archive.read_bytes.return_value = gzip.compress(json.dumps(data).encode(), compresslevel=1)
                audit_tui.audit(archive)


if __name__ == "__main__":
    unittest.main()
