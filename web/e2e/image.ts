import { createHash } from "node:crypto";
import type { APIRequestContext } from "@playwright/test";
import { ADMIN, expect, P } from "./fixtures";
import { PASSWORD } from "./global-setup";

const sha = (b: Buffer | string) => `sha256:${createHash("sha256").update(b).digest("hex")}`;
const MANIFEST = "application/vnd.oci.image.manifest.v1+json";
const INDEX = "application/vnd.oci.image.index.v1+json";
/** The image of the project the specs share: its path. */
export const name = P.slice(1);

/** Pushes a one-layer image as `docker push` does, under each of `tags`; one for each of `archs` under
 *  an index where there are several. Gives the token it used, and the digest of each platform's. */
export async function pushTo(request: APIRequestContext, image: string, tags: string[], archs = ["amd64"]) {
  const auth = `Basic ${Buffer.from(`${ADMIN}:${PASSWORD}`).toString("base64")}`;
  const tok = await (await request.get(`/jwt/auth?service=container_registry&scope=repository:${image}:pull,push`, { headers: { authorization: auth } })).json();
  const bearer = { authorization: `Bearer ${tok.token}` };
  const put = async (reference: string, type: string, data: string) =>
    expect((await request.put(`/v2/${image}/manifests/${reference}`, { headers: { ...bearer, "content-type": type }, data })).status()).toBe(201);
  const made: { digest: string; size: number; body: string; architecture: string }[] = [];
  for (const architecture of archs) {
    const config = Buffer.from(
      JSON.stringify({ architecture, os: "linux", config: { Entrypoint: ["/app"], Labels: { "e2e.tag": tags[0] } }, history: [{ created_by: "RUN /bin/sh -c make shop # buildkit" }] }),
    );
    const layer = Buffer.from(`layer of ${tags[0]} ${architecture}`);
    for (const b of [config, layer]) {
      const r = await request.post(`/v2/${image}/blobs/uploads/?digest=${sha(b)}`, { headers: bearer, data: b });
      expect(r.status()).toBe(201);
    }
    const body = JSON.stringify({
      schemaVersion: 2,
      mediaType: MANIFEST,
      config: { mediaType: "application/vnd.oci.image.config.v1+json", digest: sha(config), size: config.length },
      layers: [{ mediaType: "application/vnd.oci.image.layer.v1.tar+gzip", digest: sha(layer), size: layer.length }],
    });
    made.push({ digest: sha(body), size: body.length, body, architecture });
  }
  if (made.length === 1) for (const tag of tags) await put(tag, MANIFEST, made[0].body);
  else {
    for (const m of made) await put(m.digest, MANIFEST, m.body);
    const manifests = made.map((m) => ({ mediaType: MANIFEST, digest: m.digest, size: m.size, platform: { os: "linux", architecture: m.architecture } }));
    for (const tag of tags) await put(tag, INDEX, JSON.stringify({ schemaVersion: 2, mediaType: INDEX, manifests }));
  }
  return { bearer, digests: made.map((m) => m.digest) };
}

export const push = async (request: APIRequestContext, tag: string) => (await pushTo(request, name, [tag])).bearer;
