import { generateKeyPairSync, sign } from "node:crypto";
import type { APIRequestContext } from "@playwright/test";

// A Forgust runner the spec plays (the protocol of crates/forgust-runner-protocol): it
// registers with a runner's token, proves it holds its key on the WebSocket, and accepts
// the jobs the server pushes; the spec uploads what it wants with the job's token, then
// says how the job ended.

export type Job = {
  id: number;
  name: string;
  pipeline_id: number;
  token: string;
  steps: { id: string; name: string }[];
  env: { name: string; value: string }[];
};

/** What a report is uploaded as, from crates/forgust-runner-protocol/src/job.rs. */
const REPORT_FILES: Record<string, string> = {
  ai_review: "ai-review.json.gz",
  junit: "junit.xml.gz",
  coverage_report: "coverage.xml.gz",
  dotenv: ".env.gz",
  scip: "index.scip.gz",
  sast: "sast.json.gz",
  secret_detection: "secret-detection.json.gz",
  dependency_scanning: "dependency-scanning.json.gz",
  container_scanning: "container-scanning.json.gz",
};

/** What a runner says of its machine: its size and use, its caches, the most each job may use. */
export type Machine = { host?: object; cache?: object; limits?: { cpu_millis?: number; memory_bytes?: number } };

/** The server the specs run against (playwright.config.ts's baseURL). */
export const E2E_URL = process.env.FORGUST_E2E_URL ?? "http://127.0.0.1:18491";

export class FakeForgustRunner {
  private ws!: WebSocket;
  private queue: Job[] = [];
  private waiting: ((j: Job) => void)[] = [];
  private beat: ReturnType<typeof setInterval> | null = null;
  /** How much of each job's log was sent. */
  private logged = new Map<number, number>();
  /** Jobs whose end the server recorded, and who waits for it. */
  private recorded = new Set<number>();
  private onRecorded = new Map<number, () => void>();

  private constructor(
    private request: APIRequestContext,
    private base: string,
  ) {}

  /** Register with `token` (Admin > Runners) and connect. */
  static async start(request: APIRequestContext, base: string, token: string, machine: Machine = {}): Promise<FakeForgustRunner> {
    base = base.replace(/\/+$/, "");
    // Node 26, as the README asks: 22 has no ML-DSA
    const { publicKey, privateKey } = generateKeyPairSync("ml-dsa-65");
    const { pub } = publicKey.export({ format: "jwk" }) as { pub: string };
    const raw = Buffer.from(pub, "base64url").toString("hex");
    const version = (await (await request.get(`${base}/api/v1/version`)).json()).version as string;
    const platform = { os: "linux", arch: "x86_64" };
    const reg = await request.post(`${base}/api/runner/v1/register`, {
      data: { token, public_key: { alg: "ml_dsa_65", key: raw }, name: "e2e", runner_version: version, platform },
    });
    if (!reg.ok()) throw new Error(`register: ${reg.status()} ${await reg.text()}`);
    const runnerId: number = (await reg.json()).runner_id;

    const r = new FakeForgustRunner(request, base);
    r.ws = new WebSocket(`${base.replace(/^http/, "ws")}/api/runner/v1/connect`);
    const send = (m: unknown) => r.ws.send(JSON.stringify(m));
    await new Promise<void>((resolve, reject) => {
      r.ws.onerror = () => reject(new Error("the runner's connection failed"));
      r.ws.onopen = () =>
        send({
          type: "hello",
          protocol: 1,
          runner_id: runnerId,
          runner_version: version,
          name: "e2e",
          platform,
          executors: [{ kind: "docker", slots_total: 1, slots_free: 1, limits: machine.limits }],
          host: machine.host,
          features: [],
        });
      r.ws.onmessage = (e) => {
        if (typeof e.data !== "string") return;
        const m = JSON.parse(e.data);
        switch (m.type) {
          case "challenge": {
            const payload = `forgust-runner-auth\nprotocol=1\nurl=${base}\nrunner=${runnerId}\nnonce=${m.nonce}\n`;
            send({ type: "authenticate", signature: sign(null, Buffer.from(payload), privateKey).toString("hex") });
            break;
          }
          case "welcome":
            r.beat = setInterval(() => send({ type: "heartbeat" }), m.heartbeat_secs * 1000);
            if (machine.cache) send({ type: "heartbeat", cache: machine.cache, host: machine.host });
            resolve();
            break;
          case "refused":
            reject(new Error(`refused: ${m.message}`));
            break;
          case "recorded": {
            r.recorded.add(m.job);
            r.onRecorded.get(m.job)?.();
            r.onRecorded.delete(m.job);
            break;
          }
          case "assign": {
            send({ type: "accept", job: m.job.id });
            const job = m.job as Job;
            const w = r.waiting.shift();
            if (w) w(job);
            else r.queue.push(job);
            break;
          }
        }
      };
    });
    return r;
  }

  /** The next job the server gives this runner. */
  next(timeoutMs = 20_000): Promise<Job> {
    const ready = this.queue.shift();
    if (ready) return Promise.resolve(ready);
    return new Promise((resolve, reject) => {
      const t = setTimeout(() => reject(new Error("no job for the runner")), timeoutMs);
      this.waiting.push((j) => {
        clearTimeout(t);
        resolve(j);
      });
    });
  }

  /**
   * Append `text` to the job's log: lines as the runner writes them
   * (`<time> 00O <content>`, crates/forgust-runner-protocol/src/log.rs), in a
   * binary frame (`kind u8 | job u64 | offset u64 | bytes`, its frame.rs).
   */
  log(job: Job, text: string) {
    const data = Buffer.from(text);
    const offset = this.logged.get(job.id) ?? 0;
    const head = Buffer.alloc(17);
    head.writeUInt8(1, 0);
    head.writeBigUInt64BE(BigInt(job.id), 1);
    head.writeBigUInt64BE(BigInt(offset), 9);
    this.ws.send(Buffer.concat([head, data]));
    this.logged.set(job.id, offset + data.length);
  }

  /** The job goes on to its next phase: `image_pull`, `step` (with the step's id)… */
  phase(job: Job, kind: string, id?: string) {
    this.ws.send(JSON.stringify({ type: "phase", job: job.id, phase: { kind, ...(id ? { id } : {}) }, at_unix_ms: Date.now() }));
  }

  /**
   * Upload an artifact of `fileType` with the job's token: a report (gzipped
   * here, as the runner does), or the `archive` of the job's paths (a zip).
   */
  async upload(job: Job, fileType: string, data: Buffer): Promise<void> {
    const { gzipSync } = await import("node:zlib");
    const archive = fileType === "archive";
    const body = archive ? data : gzipSync(data);
    const url = (rest: string) => `${this.base}/api/runner/v1/jobs/${job.id}/${rest}`;
    const headers = { "JOB-TOKEN": job.token };
    const start = await this.request.post(url("uploads"), {
      headers,
      data: {
        kind: "artifact",
        file_type: fileType,
        file_format: archive ? "zip" : "gzip",
        filename: archive ? "artifacts.zip" : (REPORT_FILES[fileType] ?? "report.gz"),
        size: body.length,
      },
    });
    if (start.status() !== 201) throw new Error(`upload: ${start.status()} ${await start.text()}`);
    const ticket = await start.json();
    const put = await this.request.put(`${this.base}${ticket.url}`, { headers, data: body });
    if (put.status() !== 204) throw new Error(`upload's bytes: ${put.status()}`);
    const done = await this.request.post(url(`uploads/${ticket.id}/done`), { headers });
    if (done.status() !== 201) throw new Error(`upload done: ${done.status()}`);
  }

  /**
   * The job ends: resolves once the server recorded it. Its slot comes free
   * again unless `free` is false (the runner then takes no other job).
   */
  finish(job: Job, outcome: "success" | "failed", { free = true }: { free?: boolean } = {}): Promise<void> {
    const recorded = new Promise<void>((resolve, reject) => {
      if (this.recorded.has(job.id)) return resolve();
      const t = setTimeout(() => reject(new Error(`job ${job.id}'s end not recorded`)), 20_000);
      this.onRecorded.set(job.id, () => {
        clearTimeout(t);
        resolve();
      });
    });
    const m: Record<string, unknown> = { type: "finished", job: job.id, outcome, log_offset: this.logged.get(job.id) ?? 0 };
    if (outcome === "failed") Object.assign(m, { failure_reason: "script_failure", exit_code: 1 });
    this.ws.send(JSON.stringify(m));
    // its environment cleaned up: the slot is free again (the server frees it on this only)
    if (free) this.ws.send(JSON.stringify({ type: "capacity", executors: [{ kind: "docker", slots_total: 1, slots_free: 1 }] }));
    return recorded;
  }

  close() {
    if (this.beat) clearInterval(this.beat);
    this.ws.close();
  }
}
