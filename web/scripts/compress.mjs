// The app's files, compressed once, as they are built, beside themselves (`x.js.br`, `x.js.gz`): the server sends
// the one a browser reads as it is (`spa`, crates/forgust-server/src/web.rs), a quarter of its size, for no work of
// its own. Fonts and pictures are compressed already.
import { readdir, readFile, writeFile } from "node:fs/promises";
import { promisify } from "node:util";
import { brotliCompress, constants, gzip } from "node:zlib";

const dir = new URL("../dist/assets/", import.meta.url);
const files = (await readdir(dir)).filter((f) => /\.(js|css|svg|ttf|json|wasm)$/.test(f));
const total = { files: 0, raw: 0, br: 0, gz: 0 };
await Promise.all(
  files.map(async (name) => {
    const raw = await readFile(new URL(name, dir));
    // smaller than a packet or so: sent as it is
    if (raw.length < 1024) return;
    const [br, gz] = await Promise.all([
      promisify(brotliCompress)(raw, { params: { [constants.BROTLI_PARAM_SIZE_HINT]: raw.length } }),
      promisify(gzip)(raw, { level: constants.Z_BEST_COMPRESSION }),
    ]);
    await Promise.all([writeFile(new URL(`${name}.br`, dir), br), writeFile(new URL(`${name}.gz`, dir), gz)]);
    total.files++;
    total.raw += raw.length;
    total.br += br.length;
    total.gz += gz.length;
  }),
);
const mb = (n) => `${(n / 1e6).toFixed(1)} MB`;
console.log(`${total.files} files compressed: ${mb(total.raw)}, ${mb(total.br)} in brotli, ${mb(total.gz)} in gzip`);
