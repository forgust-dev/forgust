import { createHash } from "node:crypto";
import { crc32 } from "node:zlib";
import type { APIRequestContext } from "@playwright/test";
import { ADMIN, expect } from "./fixtures";
import { PASSWORD } from "./global-setup";

/** A zip of files kept as they are: what a wheel is. */
function zip(files: Record<string, string>): Buffer {
  const parts: Buffer[] = [];
  const list: Buffer[] = [];
  let at = 0;
  for (const [path, text] of Object.entries(files)) {
    const [name, data] = [Buffer.from(path), Buffer.from(text)];
    const facts = Buffer.alloc(26);
    facts.writeUInt16LE(20, 0);
    facts.writeUInt16LE(0x21, 8); // 1 January 1980
    facts.writeUInt32LE(crc32(data), 10);
    facts.writeUInt32LE(data.length, 14);
    facts.writeUInt32LE(data.length, 18);
    facts.writeUInt16LE(name.length, 22);
    const entry = Buffer.concat([Buffer.from("PK\x03\x04"), facts, name, data]);
    const tail = Buffer.alloc(14);
    tail.writeUInt32LE(at, 10);
    list.push(Buffer.concat([Buffer.from("PK\x01\x02\x14\x00"), facts, tail, name]));
    parts.push(entry);
    at += entry.length;
  }
  const names = Buffer.concat(list);
  const end = Buffer.alloc(18);
  end.writeUInt16LE(list.length, 4);
  end.writeUInt16LE(list.length, 6);
  end.writeUInt32LE(names.length, 8);
  end.writeUInt32LE(at, 12);
  return Buffer.concat([...parts, names, Buffer.from("PK\x05\x06"), end]);
}

/** Publishes a version of the package Demo-Tool, as uv and twine do. */
export async function publish(request: APIRequestContext, project: number, version: string) {
  const info = `demo_tool-${version}.dist-info`;
  const metadata = `Metadata-Version: 2.1\nName: Demo-Tool\nVersion: ${version}\nSummary: Counts parcels\nRequires-Python: >=3.10\nRequires-Dist: httpx>=0.27\nDescription-Content-Type: text/markdown\n\n# Demo tool\n\nIt counts.\n`;
  const buffer = zip({ "demo_tool/__init__.py": "", [`${info}/METADATA`]: metadata, [`${info}/WHEEL`]: "Wheel-Version: 1.0\n" });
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
