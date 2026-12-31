import unittest

from ci_summary import compare
from ci_timing import analyze, build_evidence


def stamp(second):
    return f"2026-12-28T08:00:{second:02d}Z" if second is not None else None


def job(number, name, created, start, end, result="success", attempt=1):
    return {
        "id": number,
        "name": name,
        "html_url": f"https://example.org/job/{number}",
        "run_id": 10,
        "run_attempt": attempt,
        "created_at": stamp(created),
        "started_at": stamp(start),
        "completed_at": stamp(end),
        "status": "completed",
        "conclusion": result,
    }


class TimingTests(unittest.TestCase):
    def setUp(self):
        self.run = {
            "id": 10,
            "run_attempt": 1,
            "html_url": "https://example.org/runs/10",
            "head_sha": "abc",
            "created_at": stamp(0),
            "run_started_at": stamp(1),
            "status": "completed",
            "conclusion": "failure",
        }

    def test_matrix_gate_and_independent_work(self):
        workflow = {"jobs": {
            "plan": {},
            "shard": {"name": "Test (${{ matrix.i }}/${{ strategy.job-total }})", "needs": "plan"},
            "other": {},
            "verification": {"name": "Experimental verdict", "needs": ["plan", "shard"]},
        }}
        jobs = [
            job(1, "plan", 1, 3, 7),
            job(2, "Test (1/2)", 8, 10, 30),
            job(3, "Test (2/2)", 9, 15, 20, "failure"),
            job(4, "other", 2, 6, 45),
            job(5, "Experimental verdict", 32, 35, 40, "failure"),
        ]
        jobs[2]["steps"] = [
            {"name": name, "started_at": stamp(start), "completed_at": stamp(end), "conclusion": result}
            for name, start, end, result in [
                ("Set up job", 15, 16, "success"),
                ("Download artifact", 16, 19, "failure"),
                ("Test", None, None, "skipped"),
            ]
        ]
        report = analyze(self.run, {"jobs": jobs}, workflow)
        rows = {row["id"]: row for row in report["jobs"]}
        self.assertEqual(report["critical_path_ids"], [1, 2, 5])
        self.assertEqual(report["last_prerequisite_id"], 2)
        self.assertEqual(report["wall_s"], 40)
        self.assertEqual(report["runner_minutes"], 73 / 60)
        self.assertEqual(rows[5]["dependency_ids"], [1, 2, 3])
        self.assertEqual(rows[5]["creation_delay_s"], 2)
        self.assertEqual(rows[4]["creation_delay_s"], 2)
        self.assertEqual(rows[4]["queue_s"], 4)
        self.assertEqual(rows[3]["spare_s"], 10)
        self.assertEqual(rows[3]["conclusion"], "failure")
        self.assertEqual([s["duration_s"] for s in rows[3]["steps"]], [1, 3, None])
        self.assertEqual(rows[3]["steps"][1]["conclusion"], "failure")

    def test_retry_excludes_copied_executions(self):
        self.run.update(run_attempt=2, created_at=stamp(25), run_started_at=stamp(24), conclusion="success")
        workflow = {"jobs": {
            "build": {},
            "verification": {"name": "Merge verification", "needs": "build"},
        }}
        jobs = [job(1, "build", 26, 2, 20, attempt=2), job(2, "Merge verification", 27, 30, 36, attempt=2)]
        report = analyze(self.run, {"jobs": jobs}, workflow)
        self.assertEqual(report["wall_s"], 11)
        self.assertEqual(report["runner_minutes"], 0.1)
        self.assertEqual(report["critical_path_ids"], [2])
        self.assertTrue(report["jobs"][0]["reused"])
        self.assertIsNone(report["jobs"][0]["queue_s"])
        self.assertEqual(report["jobs"][1]["creation_delay_s"], 2)

    def test_cancelled_without_verdict(self):
        self.run["conclusion"] = "cancelled"
        jobs = [job(1, "build", 1, 3, 10, "cancelled"), job(2, "lint", 4, 4, 3, "skipped")]
        report = analyze(self.run, {"jobs": jobs}, {"jobs": {"build": {}, "lint": {}, "verification": {}}})
        self.assertEqual(report["missing_jobs"], ["verification"])
        self.assertIsNone(report["wall_s"])
        self.assertEqual(report["runner_minutes"], 7 / 60)
        self.assertEqual(report["jobs"][0]["conclusion"], "cancelled")

    def test_failed_build_can_leave_the_shard_index_empty(self):
        workflow = {'jobs': {
            'build': {},
            'shard': {'name': 'Test (shard ${{ matrix.index }}/3)', 'needs': 'build'},
            'verification': {'needs': ['build', 'shard']},
        }}
        jobs = [job(1, 'build', 0, 1, 5, 'failure'),
                job(2, 'Test (shard /3)', 5, 5, 5, 'skipped'),
                job(3, 'verification', 6, 7, 8, 'failure')]
        result = analyze(self.run, {'jobs': jobs}, workflow)
        self.assertEqual(result['critical_path_ids'], [1, 3])
        self.assertEqual(result['missing_jobs'], [])
        jobs[1]['conclusion'] = 'success'
        with self.assertRaises(ValueError):
            analyze(self.run, {'jobs': jobs}, workflow)

    def test_fresh_receipt_and_cache_outcomes_are_distinct(self):
        log = '\n'.join([
            'No cache found.', 'Cache hit for: setup-uv-a', '  Compiling rustx v1',
            'Cargo lib:rustx fresh=True', '1.20s cargo test --lib',
            'Artifact helpers has been successfully uploaded! Final size is 900 bytes. Artifact ID is 1',
        ])
        result = build_evidence(log)
        self.assertEqual(result['cache'], ['No cache found.', 'Cache hit for: setup-uv-a'])
        self.assertEqual(result['workspace_compiles'], ['rustx'])
        self.assertEqual(result['cargo'], ['Cargo lib:rustx fresh=True', '1.20s cargo test --lib'])
        self.assertEqual(result['uploads'], {'helpers': '900'})

    def test_only_matched_successful_first_attempts_contribute_to_wait(self):
        def row(arm, pair, duration, result='success', attempt=1, cache='cold'):
            run = dict(self.run, conclusion=result, run_attempt=attempt)
            verdict = job(1, 'verification', 0, 1, duration, result, attempt)
            data = analyze(run, {'jobs': [verdict]}, {'jobs': {'verification': {}}})
            return dict(data, arm=arm, pair=pair, cache=cache, source='abc')

        runs = [row('A', 1, 12), row('C', 1, 9), row('A', 2, 32),
                row('C', 2, 22, 'failure'), row('C', 2, 13, attempt=2),
                row('A', 1, 8, cache='warm'), row('C', 1, 10, cache='warm')]
        result = compare(runs)
        self.assertEqual(len(result['attempts']), 7)
        self.assertEqual(result['matched']['warm']['C-A']['wall_s']['paired_changes'], {1: 2})
        cold = result['matched']['cold']
        self.assertEqual(cold['C-A']['pairs'], [1])
        self.assertEqual(cold['C-A']['wall_s']['paired_changes'], {1: -3})
        self.assertEqual(cold['C-A']['runner_min']['median_change'], -0.05)
        runs[0]['conclusion'] = 'failure'
        self.assertEqual(compare(runs)['matched']['cold']['C-A']['pairs'], [])

    def test_rejects_truncated_or_mixed_attempts(self):
        with self.assertRaises(ValueError):
            analyze(self.run, {"jobs": [], "total_count": 1}, {"jobs": {}})
        with self.assertRaises(ValueError):
            analyze(self.run, {"jobs": [job(1, "build", 1, 2, 3, attempt=2)]}, {"jobs": {"build": {}}})
