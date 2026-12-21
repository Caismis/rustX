# Workbench STEP measurements for #602

The [paired samples](paired.csv) compare the production Workbench bulk-lexer WASM importer (`lexer`) with the Linux Product Host converter at one and eight threads. The input and preview limits in [Geometry previews](../geometry-previews.md#linux-workbench-native-step-preview-602) are unchanged.

## Results

All 144 opens succeeded. Each cell gives the median time in milliseconds to the first whole-model frame for three cold opens and three warm opens, in that order. The [CSV](paired.csv) includes full-detail timestamps and individual measurements for all 144 opens.

| Logical CPUs | Model | WASM cold / warm | Native 1 cold / warm | Native 8 cold / warm |
|---|---|---:|---:|---:|
| 0-15 | mounting-bracket | 645 / 284 | 498 / 266 | 498 / 216 |
| 0-15 | instance-colors | 565 / 218 | 466 / 216 | 450 / 216 |
| 0-15 | bracket-array | 693 / 332 | 515 / 243 | 517 / 282 |
| 0-15 | large-bspline | 12164 / 10366 | 11559 / 11265 | 11497 / 11316 |
| 0-1 | mounting-bracket | 2333 / 1358 | 1273 / 698 | 1246 / 787 |
| 0-1 | instance-colors | 1964 / 780 | 1206 / 553 | 1157 / 700 |
| 0-1 | bracket-array | 2499 / 1260 | 1357 / 841 | 1228 / 860 |
| 0-1 | large-bspline | 15554 / 12543 | 12420 / 11758 | 12310 / 12022 |

Keep the native converter opt-in. The strongest improvement here was under CPU restriction. The large B-spline on CPUs 0-15 illustrates why first appearance and full detail both matter. Warm WASM displayed the first whole model in 10.37 s and reached full detail at 11.88 s. Native 8 delivered both at 11.32 s. On a cold open, WASM reached full detail at 13.58 s and native 8 at 11.50 s. Parsing alone consumed 8.71 s on the latter path, leaving little scope for extra meshing threads to change that result.

For that cold case, median browser peak RSS fell from 2414 MiB to 1170 MiB. Host RSS was 590 MiB with WASM and 612 MiB with native 8. The helper itself peaked at 1195 MiB. The browser reduction therefore does not establish a comparable system-wide saving. The small sample, software renderer and unavailable industrial models limit generalization. These measurements do not change the #534 performance clock or budgets.

## Generated workloads

All [90 additional opens](wave.csv) succeeded. Each cell gives the median first-frame time in milliseconds and the range across five rounds on CPUs 0 through 15. Local Rust builds and tests shared the machine during these runs. Treat overlapping ranges as inconclusive.

| Model and state | WASM | Native 1 | Native 8 |
|---|---:|---:|---:|
| wave-4 cold | 1755 (1690 to 1796) | 1594 (1502 to 1733) | 1567 (1548 to 1664) |
| wave-4 warm | 1233 (1182 to 1366) | 1359 (1316 to 1432) | 1315 (1264 to 1358) |
| large-step cold | 4266 (4185 to 4284) | 3965 (3952 to 4294) | 4018 (3948 to 4484) |
| large-step warm | 3415 (3383 to 3749) | 3742 (3699 to 3882) | 3747 (3665 to 3816) |
| wave-12 cold | 6063 (5865 to 7299) | 5995 (5731 to 8001) | 5596 (5486 to 5745) |
| wave-12 warm | 5015 (4883 to 7576) | 5716 (5480 to 6464) | 5344 (5305 to 5381) |

The cold `wave-12` median favored native 8. The warm ranges overlap. On cold native 8 opens the median parse took 4,175 ms and meshing took 107 ms. More meshing threads can affect only a small part of this workload.

## Method

Each round rotates the order of the three implementations. Each cold sample gets a new Chrome process and browser context. The warm sample opens an identical copy under a different name in the same context after the previous tab closes and its WebGL context retires. Vite preview, the Product Host and the OS file cache can stay warm between rounds. The native converter starts a fresh process for each open. An occupied conversion slot rejects the operation immediately, so there is no converter queue wait. Other scheduling overhead remains in the end-to-end measurement.

`first_ms` measures from the click to the first frame showing the whole model. `full_ms` measures from the same click to full mesh detail. Both use a GPU fence and animation frame as a display proxy. Neither measures physical scanout. `submit_ms` and `fence_ms` are full-detail timestamps relative to the click. `display_prepare_ms` sums instrumented display preparation spans. `open_ms` spans preview open through the final source check. It includes native conversion when enabled. `glb_transport_ms` covers reading the preview pages and closing the operation after the open returns. Worker time includes the WASM CAD read. Native `transfer_ms` includes OCCT healing. Native `converter_ms` includes process overhead and all conversion stages. Spans overlap and cannot be added to reconstruct elapsed time. Blank fields indicate stages not measured in that path.

Linux memory samples read `VmRSS` every 100 ms and once at completion. The Product Host runs in the Vite preview process. Browser RSS sums the processes enumerated by Chrome DevTools at each sample, including GPU and renderer processes. Shared pages can count more than once and a short peak can fall between samples. These values include the application baseline. The converter independently reports its high-water RSS. Peaks need not be simultaneous.

## Builds and inputs

The test machine reported an Intel Core i9-14900K, Linux 6.14.0-37-generic and Chrome 157.0.8103.38 with ANGLE SwiftShader. CPU affinity applies to the entire benchmark process tree. The two-CPU run limits the allowed logical CPUs to 0 and 1. No physical GPU performance conclusion follows from this setup.

Both paths use OCCT 7.6.1. The native build used the source archive at `d2abb6d844231cb8f29be6894440874a4700e4a5`, the bulk lexer and glTF occurrence color patches, GCC 13, CMake 3.28.3, Ninja, local RapidJSON 1.1 headers and the Release configuration from [occt-ci.sh](../../web-console/host/step-native/occt-ci.sh). The helper used a local library search path. Its SHA-256 was `9453cb3d2e745f42ff494ce5d97d51a581eea1d0aebe0345fc485452b2e59356`. The bundled WASM SHA-256 was `0c7fbaad0ae9ed296856793c935031b69983c4124906ead2cde3e803416f1c27`. For distribution, rebuild with the repository CI recipe, verify the pinned prefix and package the matching shared libraries with the helper. The local build did not verify a CI cache manifest.

The small models come from `web-console/test/fixtures/geometry`. The large B-spline was generated with `generate-large-step.py` using `cadquery-ocp-novtk==7.9.3.1.1`, 1,450 poles on each axis. The 24.71 MB assembly, 69.73 MB part and 118.66 MB timeout assembly in the original investigation were unavailable. The large B-spline exercises parsing a single face. Assembly transfer and timeout behavior on the missing files remain open.

| Model | Bytes | SHA-256 |
|---|---:|---|
| mounting-bracket | 162365 | `a5c571259801d3377af64a122e04cfc9ea2d0d7d953e83d85a0364b2b345ba77` |
| instance-colors | 18782 | `b5a18a3e68e2d126b0c27e55dc4eccb4d04e5d20cd4ee01fff52455f6491f242` |
| bracket-array | 168057 | `36e1bcdf85073c8744fe6a5a6e006b14ba64689ebd3bbb739ea34cd4fffdff46` |
| large-bspline | 200761966 | `4224184f6684d1ec99bd7ea0c6b9887f9dd568813c5946207aa96ab6f812cce3` |
| wave-4 | 25219084 | `05e59299d85e6e2f2fa050acdf472397d2247d53782791966f8377aacb92f1c0` |
| large-step | 69752776 | `84331f152ced26763e6fdd090565a5b6d3ab9c1b6f6f1a9ffc44713d221a99a4` |
| wave-12 | 118435533 | `f2b822fc89ce7bfb039f3f07fe5f4d58420b447f89e10d19f2ceed6ff46b6a3d` |

## Reproduction

Build the workspace binaries and Web Console, sync `test-support/fake-provider` and build the native helper as in CI. From `web-console`, use the manifest below with absolute paths, then run the command once per affinity using a distinct output file. Leave `control` unset on each fixture so every round runs.

```json
{
  "builds": {"lexer": "/checkout/web-console/dist"},
  "native": {"executable": "/build/helper/rustx-step-native"},
  "fixtures": [
    {"id":"mounting-bracket", "path":"/checkout/web-console/test/fixtures/geometry/mounting-bracket.step"},
    {"id":"instance-colors", "path":"/checkout/web-console/test/fixtures/geometry/instance-colors.step"},
    {"id":"bracket-array", "path":"/checkout/web-console/test/fixtures/geometry/bracket-array.step"},
    {"id":"large-bspline", "path":"/tmp/step602/large-bspline.step"}
  ],
  "output":"/tmp/step602/results-0-15.json",
  "executablePath":"/usr/bin/google-chrome",
  "softwareWebGL":true,
  "repetitions":3,
  "diagnosticRepetitions":0
}
```

```sh
RUSTX_STEP_BROWSER_BENCHMARK=/tmp/step602/bench-0-15.json taskset -c 0-15 \
  pnpm exec playwright test --config playwright.step-browser-benchmark.config.ts
```

### Generated panel assemblies and single face

Use Python 3.11 or later with `cadquery-ocp-novtk==7.9.3.1.1`. The program exports a separate translated face for each named panel. The single-face case uses the original STEP writer. The three files approximate the missing source sizes. They exercise spline parsing and have few occurrences. A preliminary assembly of 1,393 independent solids exceeded the 256-part preview limit. It produced no frame and is excluded from the timing samples.

```sh
export RUSTX_STEP_WAVE_DIR=/tmp/step-waves
export RUSTX_NATIVE_STEP_EXECUTABLE=/build/helper/rustx-step-native
generator=test/fixtures/geometry/generate-large-step.py
python "$generator" --tiles 4 --poles 255 --output "$RUSTX_STEP_WAVE_DIR/wave-4.step"
python "$generator" --poles 860 --output "$RUSTX_STEP_WAVE_DIR/large-step.step"
python "$generator" --tiles 12 --poles 317 --output "$RUSTX_STEP_WAVE_DIR/wave-12.step"
RUSTX_REQUIRE_NATIVE_STEP=1 pnpm exec vitest run test/native-step-preview.test.ts
```

For the browser run, use those three paths as `fixtures` in the manifest above. Use each filename without `.step` as its `id`. Set `repetitions` to `5`, choose a separate output file and use CPUs 0 through 15.

## Geometry checks

`test/native-step-preview.test.ts` compares eight fixtures at both thread settings. It pairs occurrences by world placement and path, not by traversal order, then checks names, vertex and triangle counts, surface area and color assignments for each pair. Every vertex, edge midpoint and centroid of each surface must lie within one micrometer of the other surface, in both directions. Planar faces can use different triangle diagonals, as observed on the mounting bracket bolts, while a different diagonal on a curved patch fails. The GLB importer preserves occurrence labels where the WASM path reports a product name. A data table gives each fixture instance's label and world region, and the expected label comes from the region that contains the mesh. Unit controls cover an alternate planar diagonal, a saddle, permuted siblings and swapped instance names. These tests do not establish identical connectivity or CAD equivalence. The real Workbench test also rejects an AP203 external document declaration, malformed input, partial transfer and an empty wire.
