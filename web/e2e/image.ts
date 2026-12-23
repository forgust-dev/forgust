import { createHash } from "node:crypto";
import type { APIRequestContext } from "@playwright/test";
import { ADMIN, expect, P } from "./fixtures";
import { PASSWORD } from "./global-setup";

const sha = (b: Buffer | string) => `sha256:${createHash("sha256").update(b).digest("hex")}`;
/** The image of the project the specs share: its path. */
export const name = P.slice(1);

/** Pushes a one-layer image as `docker push` does; gives the token it used. */
export async function push(request: APIRequestContext, tag: string) {
  const auth = `Basic ${Buffer.from(`${ADMIN}:${PASSWORD}`).toString("base64")}`;
  const tok = await (await request.get(`/jwt/auth?service=container_registry&scope=repository:${name}:pull,push`, { headers: { authorization: auth } })).json();
  const bearer = { authorization: `Bearer ${tok.token}` };
  const config = Buffer.from(
    JSON.stringify({ architecture: "amd64", os: "linux", config: { Entrypoint: ["/app"], Labels: { "e2e.tag": tag } }, history: [{ created_by: "RUN /bin/sh -c make shop # buildkit" }] }),
  );
  const layer = Buffer.from(`layer of ${tag}`);
  for (const b of [config, layer]) {
    const r = await request.post(`/v2/${name}/blobs/uploads/?digest=${sha(b)}`, { headers: bearer, data: b });
    expect(r.status()).toBe(201);
  }
  const put = await request.put(`/v2/${name}/manifests/${tag}`, {
    headers: { ...bearer, "content-type": "application/vnd.oci.image.manifest.v1+json" },
    data: JSON.stringify({
      schemaVersion: 2,
      mediaType: "application/vnd.oci.image.manifest.v1+json",
      config: { mediaType: "application/vnd.oci.image.config.v1+json", digest: sha(config), size: config.length },
      layers: [{ mediaType: "application/vnd.oci.image.layer.v1.tar+gzip", digest: sha(layer), size: layer.length }],
    }),
  });
  expect(put.status()).toBe(201);
  return bearer;
}
