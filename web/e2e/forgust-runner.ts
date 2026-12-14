import { generateKeyPairSync, sign } from "node:crypto";
import type { APIRequestContext } from "@playwright/test";

// A Forgust runner the spec plays (the protocol of crates/forgust-runner-protocol): it
// registers with a runner's token, proves it holds its key on the WebSocket, and accepts
// the jobs the server pushes; the spec uploads what it wants with the job's token, then
// says how the job ended. Forgust's own pipelines (the Smart View's maps…) run on such
// runners.

export type Job = {
  id: number;
  name: string;
  token: string;
  steps: unknown[];
  env: { name: string; value: string }[];
};

/** What a report is uploaded as, from crates/forgust-runner-protocol/src/job.rs. */
const REPORT_FILES: Record<string, string> = { smart_view: "smart-view.json.gz", ai_review: "ai-review.json.gz" };

export class FakeForgustRunner {
  private ws!: WebSocket;
  private queue: Job[] = [];
  private waiting: ((j: Job) => void)[] = [];
  private beat: ReturnType<typeof setInterval> | null = null;

  private constructor(
    private request: APIRequestContext,
    private base: string,
  ) {}

  /** Register with `token` (Admin > Runners) and connect. */
  static async start(request: APIRequestContext, base: string, token: string): Promise<FakeForgustRunner> {
    base = base.replace(/\/+$/, "");
    const { publicKey, privateKey } = generateKeyPairSync("ed25519");
    const raw = Buffer.from(publicKey.export({ format: "jwk" }).x!, "base64url").toString("hex");
    const version = (await (await request.get(`${base}/api/v1/version`)).json()).version as string;
    const platform = { os: "linux", arch: "x86_64" };
    const reg = await request.post(`${base}/api/runner/v1/register`, {
      data: { token, public_key: { alg: "ed25519", key: raw }, name: "e2e", runner_version: version, platform },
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
          executors: [{ kind: "docker", slots_total: 1, slots_free: 1 }],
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
            resolve();
            break;
          case "refused":
            reject(new Error(`refused: ${m.message}`));
            break;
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

  /** Upload a report of `fileType` with the job's token (gzipped, as the runner does). */
  async upload(job: Job, fileType: string, data: Buffer): Promise<void> {
    const { gzipSync } = await import("node:zlib");
    const body = gzipSync(data);
    const url = (rest: string) => `${this.base}/api/runner/v1/jobs/${job.id}/${rest}`;
    const headers = { "JOB-TOKEN": job.token };
    const start = await this.request.post(url("uploads"), {
      headers,
      data: { kind: "artifact", file_type: fileType, file_format: "gzip", filename: REPORT_FILES[fileType] ?? "report.gz", size: body.length },
    });
    if (start.status() !== 201) throw new Error(`upload: ${start.status()} ${await start.text()}`);
    const ticket = await start.json();
    const put = await this.request.put(`${this.base}${ticket.url}`, { headers, data: body });
    if (put.status() !== 204) throw new Error(`upload's bytes: ${put.status()}`);
    const done = await this.request.post(url(`uploads/${ticket.id}/done`), { headers });
    if (done.status() !== 201) throw new Error(`upload done: ${done.status()}`);
  }

  /** The job ends: the server records it. */
  finish(job: Job, outcome: "success" | "failed") {
    const m: Record<string, unknown> = { type: "finished", job: job.id, outcome, log_offset: 0 };
    if (outcome === "failed") Object.assign(m, { failure_reason: "script_failure", exit_code: 1 });
    this.ws.send(JSON.stringify(m));
    // its environment cleaned up: the slot is free again (the server frees it on this only)
    this.ws.send(JSON.stringify({ type: "capacity", executors: [{ kind: "docker", slots_total: 1, slots_free: 1 }] }));
  }

  close() {
    if (this.beat) clearInterval(this.beat);
    this.ws.close();
  }
}

/** The job's variable `name`. */
export const jobVar = (job: Job, name: string) => [...job.env].reverse().find((e) => e.name === name)?.value;
