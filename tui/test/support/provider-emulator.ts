import { spawn, type ChildProcessWithoutNullStreams } from "node:child_process";
import { createInterface } from "node:readline";
import { fileURLToPath } from "node:url";

const PROJECT = fileURLToPath(
  new URL("../../../test-support/fake-provider", import.meta.url),
);

const AWAIT_TIMEOUT_MS = 20_000;

interface Ready {
  readonly ready: true;
  readonly host: string;
  readonly port: number;
  readonly scenario: string;
}

interface Diagnostics {
  text: string;
}

export class ProviderEmulator {
  readonly #child: ChildProcessWithoutNullStreams;
  readonly #ready: Ready;
  readonly #diagnostics: Diagnostics;

  private constructor(
    child: ChildProcessWithoutNullStreams,
    ready: Ready,
    diagnostics: Diagnostics,
  ) {
    this.#child = child;
    this.#ready = ready;
    this.#diagnostics = diagnostics;
  }

  static async start(scenario: string): Promise<ProviderEmulator> {
    const child = spawn(
      "uv",
      [
        "run",
        "--project",
        PROJECT,
        "--frozen",
        "fake-provider",
        "--scenario",
        scenario,
        "--port",
        "0",
      ],
      { stdio: ["pipe", "pipe", "pipe"] },
    );

    const diagnostics: Diagnostics = { text: "" };
    child.stderr.setEncoding("utf8");
    child.stderr.on("data", (chunk: string) => {
      diagnostics.text += chunk;
    });

    const lines = createInterface({ input: child.stdout });
    const first = await new Promise<string>((resolve, reject) => {
      const timer = setTimeout(
        () =>
          reject(
            new Error(
              `the provider emulator never reported readiness\n${diagnostics.text}`,
            ),
          ),
        AWAIT_TIMEOUT_MS,
      );
      lines.once("line", (line: string) => {
        clearTimeout(timer);
        resolve(line);
      });
      child.once("exit", (code) => {
        clearTimeout(timer);
        reject(
          new Error(
            `the provider emulator exited with ${code} before readiness\n${diagnostics.text}`,
          ),
        );
      });
    });
    lines.on("line", () => {});

    const ready = JSON.parse(first) as Ready;
    if (ready.ready !== true || ready.scenario !== scenario) {
      child.kill("SIGKILL");
      throw new Error(`unexpected readiness record: ${first}`);
    }
    return new ProviderEmulator(child, ready, diagnostics);
  }

  static async available(): Promise<boolean> {
    return await new Promise((resolve) => {
      const probe = spawn("uv", ["--version"], { stdio: "ignore" });
      probe.once("error", () => resolve(false));
      probe.once("exit", (code) => resolve(code === 0));
    });
  }

  get baseUrl(): string {
    return `http://${this.#ready.host}:${this.#ready.port}`;
  }

  /** The OpenAI-family `baseUrl` to configure in the model catalog. */
  url(path = "/v1"): string {
    return `${this.baseUrl}${path}`;
  }

  async requests(): Promise<readonly Record<string, unknown>[]> {
    const body = (await this.#control("GET", "/requests")) as {
      requests: Record<string, unknown>[];
    };
    return body.requests;
  }

  async awaitGate(name: string, timeoutMs = AWAIT_TIMEOUT_MS): Promise<void> {
    await this.#control("GET", `/observations/await?kind=gate_reached&name=${encodeURIComponent(name)}&timeoutMs=${timeoutMs}`);
  }

  async releaseGate(name: string): Promise<void> {
    await this.#control("POST", `/gates/${encodeURIComponent(name)}/release`);
  }

  get diagnostics(): string {
    return this.#diagnostics.text;
  }

  async finish(): Promise<void> {
    let report: { ok?: boolean } = {};
    let exit: { code: number | null; signal: NodeJS.Signals | null };
    try {
      report = (await this.#control("POST", "/shutdown")) as { ok?: boolean };
    } finally {
      exit = await this.#exit();
    }
    if (report.ok !== true) {
      throw new Error(
        `the ${this.#ready.scenario} scenario was not satisfied: ` +
          `${JSON.stringify(report, null, 2)}\n${this.#diagnostics.text}`,
      );
    }
    if (exit.code !== 0) {
      throw new Error(
        `the provider emulator exited with code ${exit.code} / signal ` +
          `${exit.signal}\n${this.#diagnostics.text}`,
      );
    }
  }

  async stop(): Promise<void> {
    try {
      await this.#control("POST", "/shutdown");
    } finally {
      this.#child.stdin.end();
      await this.#exit();
    }
  }

  async #exit(): Promise<{ code: number | null; signal: NodeJS.Signals | null }> {
    if (this.#child.exitCode !== null || this.#child.signalCode !== null) {
      return { code: this.#child.exitCode, signal: this.#child.signalCode };
    }
    // Closing stdin is the emulator's documented shutdown signal; the kill
    // is only a deadlock backstop.
    this.#child.stdin.end();
    return await new Promise((resolve) => {
      const timer = setTimeout(() => {
        this.#child.kill("SIGKILL");
        resolve({ code: null, signal: "SIGKILL" });
      }, 10_000);
      this.#child.once("exit", (code, signal) => {
        clearTimeout(timer);
        resolve({ code, signal });
      });
    });
  }

  async #control(method: string, path: string): Promise<unknown> {
    const response = await fetch(`${this.baseUrl}/__control${path}`, {
      method,
    });
    const body = await response.json();
    if (!response.ok && !path.startsWith("/shutdown")) {
      throw new Error(
        `control ${method} ${path} failed: ${JSON.stringify(body)}`,
      );
    }
    return body;
  }
}
