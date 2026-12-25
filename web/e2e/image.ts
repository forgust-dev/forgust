import { createHash } from "node:crypto";
import type { APIRequestContext } from "@playwright/test";
import { ADMIN, expect, P } from "./fixtures";
import { PASSWORD } from "./global-setup";

const sha = (b: Buffer | string) => `sha256:${createHash("sha256").update(b).digest("hex")}`;
const MANIFEST = "application/vnd.oci.image.manifest.v1+json";
const INDEX = "application/vnd.oci.image.index.v1+json";
const IMAGE = { config: "application/vnd.oci.image.config.v1+json", layer: "application/vnd.oci.image.layer.v1.tar+gzip" };
const CHART = { config: "application/vnd.cncf.helm.config.v1+json", layer: "application/vnd.cncf.helm.chart.content.v1.tar+gzip" };
/** The image of the project the specs share: its path. */
export const name = P.slice(1);

/** What `docker login` is given to push to `image`: as the admin, or as a job by its own token. */
export async function signIn(request: APIRequestContext, image: string, user = ADMIN, password = PASSWORD) {
  const auth = `Basic ${Buffer.from(`${user}:${password}`).toString("base64")}`;
  const { token } = await (await request.get(`/jwt/auth?service=container_registry&scope=repository:${image}:pull,push`, { headers: { authorization: auth } })).json();
  return { authorization: `Bearer ${token}` };
}

/** What `docker login` opens of an image, to whoever signs in so, with nothing else: `pull`, `push`, `delete`. */
export async function granted(origin: string, image: string, user: string, password: string): Promise<string[]> {
  const auth = `Basic ${Buffer.from(`${user}:${password}`).toString("base64")}`;
  const r = await fetch(`${origin}/jwt/auth?service=container_registry&scope=repository:${image}:pull,push,delete`, { headers: { authorization: auth } });
  if (!r.ok) return [];
  const [, claims] = ((await r.json()) as { token: string }).token.split(".");
  return JSON.parse(Buffer.from(claims, "base64url").toString()).access[0]?.actions ?? [];
}

/** Pushes a one-layer image as `docker push` does, under each of `tags`, the first one making it another
 *  image; one for each of `archs` under an index where there are several; or a chart, as `helm push`
 *  does. Gives the token it used, and the digest of each platform's. */
export async function pushTo(
  request: APIRequestContext,
  image: string,
  tags: string[],
  { archs = ["amd64"], chart = false, bearer }: { archs?: string[]; chart?: boolean; bearer?: { authorization: string } } = {},
) {
  const as = bearer ?? (await signIn(request, image));
  const types = chart ? CHART : IMAGE;
  const put = async (reference: string, type: string, data: string) =>
    expect((await request.put(`/v2/${image}/manifests/${reference}`, { headers: { ...as, "content-type": type }, data })).status()).toBe(201);
  const made: { digest: string; size: number; body: string; architecture: string }[] = [];
  for (const architecture of archs) {
    const config = Buffer.from(
      JSON.stringify(
        chart
          ? { apiVersion: "v2", name: image.split("/").at(-1), version: tags[0] }
          : { architecture, os: "linux", config: { Entrypoint: ["/app"], Labels: { "e2e.tag": tags[0] } }, history: [{ created_by: "RUN /bin/sh -c make shop # buildkit" }] },
      ),
    );
    const layer = Buffer.from(`layer of ${tags[0]} ${architecture}`);
    for (const b of [config, layer]) {
      const r = await request.post(`/v2/${image}/blobs/uploads/?digest=${sha(b)}`, { headers: as, data: b });
      expect(r.status()).toBe(201);
    }
    const body = JSON.stringify({
      schemaVersion: 2,
      mediaType: MANIFEST,
      config: { mediaType: types.config, digest: sha(config), size: config.length },
      layers: [{ mediaType: types.layer, digest: sha(layer), size: layer.length }],
    });
    made.push({ digest: sha(body), size: body.length, body, architecture });
  }
  if (made.length === 1) for (const tag of tags) await put(tag, MANIFEST, made[0].body);
  else {
    for (const m of made) await put(m.digest, MANIFEST, m.body);
    const manifests = made.map((m) => ({ mediaType: MANIFEST, digest: m.digest, size: m.size, platform: { os: "linux", architecture: m.architecture } }));
    for (const tag of tags) await put(tag, INDEX, JSON.stringify({ schemaVersion: 2, mediaType: INDEX, manifests }));
  }
  return { bearer: as, digests: made.map((m) => m.digest) };
}

export const push = async (request: APIRequestContext, tag: string) => (await pushTo(request, name, [tag])).bearer;
