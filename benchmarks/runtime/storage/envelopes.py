import json
import resource
import subprocess
import sys
import time

CASES = {
    "items": "items_deduplicates_overlaps_excludes_reasoning_context_and_current_turn",
    "range": "range_clamps_paginates_without_gaps_and_rejects_stale_or_mismatched_cursors",
    "tail": "long_tail_includes_continuation_in_the_response_budget",
    "utf8": "single_id_utf8_offset_reassembles_exactly_and_spills_oversized_tool_body",
    "ranking": "strict_recency_relaxed_bm25_phrases_or_and_filters_end_to_end",
    "continuation": "never_relaxes_on_later_page_and_trims_to_budget_without_dropping_hits",
}


def measure(executable):
    for case, name in CASES.items():
        for sample in range(-1, 5):
            before = resource.getrusage(resource.RUSAGE_CHILDREN)
            start = time.monotonic_ns()
            result = subprocess.run(
                [executable, "--test-threads=1", name],
                stdout=subprocess.PIPE,
                text=True,
                check=False,
            )
            elapsed = time.monotonic_ns() - start
            after = resource.getrusage(resource.RUSAGE_CHILDREN)
            if result.returncode or "test result: ok. 1 passed; 0 failed" not in result.stdout:
                raise RuntimeError((name, result.stdout))
            cpu = (after.ru_stime - before.ru_stime) + (after.ru_utime - before.ru_utime)
            print(
                json.dumps(
                    {"case": case, "sample": sample, "wall_ns": elapsed, "cpu_ns": round(cpu * 1e9)}
                )
            )


if __name__ == "__main__":
    measure(sys.argv[1])
