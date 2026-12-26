import { createHash } from "node:crypto";
import type { APIRequestContext } from "@playwright/test";
import { ADMIN, expect } from "./fixtures";
import { PASSWORD } from "./global-setup";
import { zip } from "./zip";

/** Publishes a version of the package Demo-Tool, as uv and twine do. */
export async function publish(request: APIRequestContext, project: number, version: string) {
  const info = `demo_tool-${version}.dist-info`;
  const metadata = `Metadata-Version: 2.1\nName: Demo-Tool\nVersion: ${version}\nSummary: Counts parcels\nRequires-Python: >=3.10\nRequires-Dist: httpx>=0.27\nDescription-Content-Type: text/markdown\n\n# Demo tool\n\nIt counts.\n`;
  const buffer = zip([
    { name: "demo_tool/__init__.py", data: Buffer.from("") },
    { name: `${info}/METADATA`, data: Buffer.from(metadata) },
    { name: `${info}/WHEEL`, data: Buffer.from("Wheel-Version: 1.0\n") },
  ]);
  const r = await request.post(`/api/v4/projects/${project}/packages/pypi`, {
    headers: { authorization: `Basic ${Buffer.from(`${ADMIN}:${PASSWORD}`).toString("base64")}` },
    multipart: {
      ":action": "file_upload",
      name: "Demo-Tool",
      version,
      sha256_digest: createHash("sha256").update(buffer).digest("hex"),
      content: { name: `demo_tool-${version}-py3-none-any.whl`, mimeType: "application/octet-stream", buffer },
    },
  });
  expect(r.status(), await r.text()).toBe(201);
}
