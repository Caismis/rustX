#!/usr/bin/env node

const argv = process.argv.slice(2);
process.stdout.write(`${JSON.stringify(argv)}\n`);

const noise = Number(process.env.FAKE_STDERR_BYTES ?? "0");
if (noise > 0) {
  process.stderr.write("x".repeat(noise));
}

if (process.env.FAKE_IGNORE_EOF === "1") {
  setInterval(() => {}, 1_000);
} else {
  process.stdin.resume();
  process.stdin.on("end", () => {
    process.exit(Number(process.env.FAKE_EXIT_CODE ?? "0"));
  });
}
