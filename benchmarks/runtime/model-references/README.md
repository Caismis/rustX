# Model reference measurements

`run.py` starts an isolated App Server for each scenario. A scripted OpenAI Chat Completions provider copies references from real tool responses into its next calls. It drives two child activations, observes and stops a live shell, reads the end of a spilled UTF-8 log and resumes a child after manual compaction. The compaction case also stops the interrupted child's surviving Job from the parent.

Run from the checkout under test. Use each revision’s own harness and binaries because the role format and tool calls changed. The output directory must be new.

```sh
set -eu
bench=benchmarks/runtime/model-references
out=$(mktemp -d)/capture
cargo build --workspace --bins --locked
uv run --script "$bench/run.py" --bin-dir target/debug --output "$out"
uv run --script "$bench/measure.py" --candidate "$out"
```

Keep raw captures local. They include server logs, Session data and request bodies. The check verifies tool calls against results, in-place resume with a new activation, Job ownership across compaction and the last three lines of the spill. Candidate checks allow UUIDs only in recorded native identity fields and check the public task and Job handles.

## Historical results for #670

Five runs per build on Linux with Python 3.12.3 and rustX 0.1.0. Each cell reports the median before and after. The measurements used the implementation before the App Server version increment, with both binaries speaking v91. The provider exchange uses the same model and tools across protocol versions.

| Scenario | Requests | Input bytes | Input tokens | Generated argument bytes | Generated argument tokens |
| --- | ---: | ---: | ---: | ---: | ---: |
| Spawn, list, wait, message, wait | 8 | 91,133 → 86,794 | 20,214 → 18,269 | 436 → 289 | 166 → 82 |
| Launch, list, output, kill | 5 | 66,018 → 63,118 | 15,186 → 13,653 | 278 → 204 | 104 → 58 |
| Spill and read | 3 | 71,431 → 70,340 | 19,055 → 18,587 | 326 → 249 | 136 → 94 |
| Two children across compaction | 16 | 223,954 → 208,195 | 51,882 → 44,313 | 883 → 613 | 322 → 170 |

Input sums complete request bodies, including tool definitions, repeated history, child requests and the summary request. The unrelated title request is excluded in both builds. Each parsed body is serialized as compact JSON with literal UTF-8. Tokens are `tiktoken` 0.12.0 `o200k_base` ordinary encodings per body. These counts estimate input size independently of provider billing and cache behavior. Generated argument counts encode each distinct call's arguments once. They are reported separately because later requests also include the same arguments in history. The Bash spill preview remained 16,384 bytes and 5,461 tokens in both builds.

## Output paths

On the Linux Execution Client the baseline Bash producer in `crates/execution-client/src/bash_capture.rs` used a directory containing a 64-hex operation digest and a 32-hex operation filename. Both foreground spill and background launch reproduced `<client-temp>/rustx-bash-<digest>-<random>/<operation>.output`. The digest came from `ProcessOperationKey::bash_output_prefix`. Neither capture exposed a literal Session UUID in the host's temporary root. The separate Client save producer used the operation ID in its locator. The local managed-output allocator already used compact names.

The Client now returns `<client-temp>/rx-<16 hex>/e-<16 hex>.output` for Bash and `r-<16 hex>.txt` for saved text. The host controls the temporary root. Each suffix is bound to the operation and directory, and exclusive creation retries collisions. A read uses the exact advertised path. Runtime journal IDs, provider tool-call IDs, paths supplied by users and arbitrary command output retain their original values.
