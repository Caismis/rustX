import { connectRemote } from "../../web-console/test/e2e/shell-actions.ts";
import { readFileSync, mkdirSync, writeFileSync } from "node:fs";
import { join, dirname, resolve } from "node:path";
import { createRequire } from "node:module";
const { chromium } = createRequire(resolve("web-console/package.json"))("@playwright/test");
const { AppServerHost } = await import(resolve("tui/src/app-server/host.ts"));
const state = JSON.parse(readFileSync(process.argv[2]));
if (state.status !== "ready" || !state.runId || !state.runtimeRoot)
  throw Error("Expected an isolated verify-rustx instance");
const active = process.argv[3] === "active";
const count = active ? 1 : Number(process.argv[3]);
if (![1, 50].includes(count)) throw Error("Expected 1, 50 or active");
const token = readFileSync(state.tokenFile, "utf8").trim();
const remote = await AppServerHost.connectRemote({ endpoint: state.endpoint, token });
const dir = join(dirname(state.settings), "home/rustx/.agents/workflows");
mkdirSync(dir, { recursive: true });
if (count === 1)
  for (let i = 0; i < 100; i++)
    writeFileSync(
      join(dir, "daily_" + i + ".yaml"),
      "description: Review\nblock:\n  input: {type: object, properties: {}, additionalProperties: false}\n  edges: [{from: workflow_start, to: done}]\n  nodes:\n    workflow_start: {type: start}\n    done: {type: return, outputs: []}\n",
    );

let activeId;
const sessions = [];
for (;;) {
  const page = await remote.listSessions(undefined, sessions.length);
  sessions.push(...page.sessions);
  if (page.nextOffset === undefined) break;
}
if (sessions.length !== (count === 1 ? 0 : 1)) throw Error("Run with 1 then 50 on a fresh instance");
for (let i = sessions.length; i < count; i++) {
  const id = (await remote.createSession({ cwd: i % 2 ? state.workspaceB : state.workspaceA })).session.id;
  await remote.renameSession(id, "bench " + i);
  if (active) activeId = id;
}
console.log("sessions", count);
await remote.shutdown();
const browser = await chromium.launch({ executablePath: "/usr/bin/google-chrome", args: ["--no-sandbox"] });
const page = await browser.newPage({ viewport: { width: 1440, height: 1000 }, locale: "en-US" });
page.setDefaultTimeout(60000);
page.on("pageerror", (e) => console.log("pageerror", e.message));
const saves = [],
  requests = new Map();
let acknowledged;
page.on("websocket", (ws) => {
  ws.on("framesent", ({ payload }) => {
    if (payload.includes("workflow_enabled")) requests.set(JSON.parse(payload).id, performance.now());
  });
  ws.on("framereceived", ({ payload }) => {
    if (!payload.includes("sources_written")) return;
    const id = JSON.parse(payload).id;
    if (requests.has(id)) {
      saves.push(performance.now() - requests.get(id));
      acknowledged();
    }
  });
});

try {
  await page.goto(state.webUrl, { waitUntil: "domcontentloaded" });
  await page.waitForSelector("[data-harness-frame]", { timeout: 20_000 });

  await connectRemote(page, state.endpoint, token);
  const home = () => page.getByRole("button", { name: "Home", exact: true }).click();
  const select = async () => {
    await home();
    await page.locator('button[data-session-id="' + activeId + '"]').click();
  };
  const send = async (text) => {
    await page.getByRole("textbox", { name: "Message", exact: true }).fill(text);
    await page.getByRole("button", { name: "Send", exact: true }).click();
  };
  const control = async (path, method = "GET") => {
    const res = await fetch(state.providerControl + "/" + path, { method });
    if (!res.ok) throw Error(await res.text());
    return res.json();
  };
  if (active) {
    await select();
    await send("Long action in A");
    await control("observations/await?kind=gate_reached&name=finish-a&timeoutMs=20000");
  }
  await page
    .getByRole("navigation", { name: "Primary navigation" })
    .getByRole("button", { name: "Workflows", exact: true })
    .click();
  await page.getByRole("tab", { name: "Global", exact: true }).click();
  const row = page.getByRole("switch").first();
  await row.waitFor();
  if ((await page.getByRole("switch").count()) !== 100) throw Error("Expected 100 Workflows");
  const times = [];
  for (let i = 0; i < (active ? 1 : 20); i++) {
    const before = await row.getAttribute("aria-checked");
    await row.evaluate((el) =>
      el.addEventListener(
        "click",
        () => {
          window.start = performance.now();
          window.paint = 0;
          const before = el.getAttribute("aria-checked");
          function tick() {
            let now = document.querySelector(
              '[aria-label="' + el.getAttribute("aria-label") + '"][role="switch"]',
            );
            if (now && now.getAttribute("aria-checked") !== before) {
              window.paint = performance.now() - window.start;
              return;
            }
            requestAnimationFrame(tick);
          }
          requestAnimationFrame(tick);
        },
        { once: true, capture: true },
      ),
    );

    const receipt = new Promise((resolve) => {
      acknowledged = resolve;
    });
    await row.click();
    await page.waitForFunction(() => window.paint > 0);
    times.push(await page.evaluate(() => window.paint));
    await Promise.race([
      receipt,
      new Promise((_, reject) => setTimeout(() => reject(Error("No save receipt")), 60000).unref()),
    ]);
    await page.waitForFunction(() => !document.querySelector('[aria-label="Saving"]'));
    await row.waitFor();
    if ((await row.getAttribute("aria-checked")) === before) throw Error("stale");
    if (readFileSync(state.settings, "utf8").includes("daily_0") !== (before === "false"))
      throw Error("Saved membership differs from switch");
  }
  if (active) {
    await control("gates/finish-a/release", "POST");
    await select();
    await page
      .getByText(/A finished/)
      .first()
      .waitFor();
    const start = performance.now();
    await send("Use B while A runs");
    await control("observations/await?kind=request_accepted&count=2&timeoutMs=15000");
    console.log("send to provider ms", performance.now() - start);
    const result = await control("requests");
    const declarations = (result.requests ?? result).map((r) =>
      r.body.tools.some((tool) => tool.function.name === "daily_0"),
    );
    console.log("daily_0 declared", declarations);
    if (declarations[0] !== false || declarations[1] !== true) throw Error("Unexpected Attempt snapshot");
  }
  for (const [name, samples] of Object.entries({ times, saves })) {
    samples.sort((a, b) => a - b);
    console.log(
      name,
      samples.length,
      samples[Math.ceil(samples.length * 0.5) - 1],
      samples[Math.ceil(samples.length * 0.95) - 1],
      samples,
    );
  }
} catch (e) {
  console.log(e.stack, (await page.locator("body").innerText()).slice(0, 600));
  process.exitCode = 1;
} finally {
  await browser.close();
}
