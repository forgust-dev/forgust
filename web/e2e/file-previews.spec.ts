import { expect, freshProject, test } from "./fixtures";

// FOR-48: a file's Preview for 3D models (STL, OBJ, glTF, GLB) and tables (CSV, TSV).

const TRIANGLES: [number, number, number][][] = [
  [
    [0, 0, 0],
    [1, 0, 0],
    [0, 1, 0],
  ],
  [
    [0, 0, 0],
    [0, 1, 0],
    [0, 0, 1],
  ],
  [
    [0, 0, 0],
    [0, 0, 1],
    [1, 0, 0],
  ],
  [
    [1, 0, 0],
    [0, 1, 0],
    [0, 0, 1],
  ],
];

const ASCII_STL = `solid tetra
${TRIANGLES.map((t) => `facet normal 0 0 0\n outer loop\n${t.map((v) => `  vertex ${v.join(" ")}`).join("\n")}\n endloop\nendfacet`).join("\n")}
endsolid tetra
`;

/** The same tetrahedron as a binary STL: an 80-byte header, a count, 50 bytes a triangle. */
function binaryStl(): Uint8Array {
  const b = new DataView(new ArrayBuffer(84 + 50 * TRIANGLES.length));
  b.setUint32(80, TRIANGLES.length, true);
  TRIANGLES.forEach((t, i) => t.flat().forEach((x, j) => b.setFloat32(84 + 50 * i + 12 + 4 * j, x, true)));
  return new Uint8Array(b.buffer);
}

const OBJ = `v 0 0 0\nv 1 0 0\nv 0 1 0\nv 0 0 1\nf 1 2 3\nf 1 3 4\nf 1 4 2\nf 2 3 4\n`;

/** A glTF triangle, its buffer in the file (`data:`), beside it (`tri.bin`), or none: a GLB's. */
function gltf(uri: string | undefined, bytes: number) {
  return {
    asset: { version: "2.0" },
    scenes: [{ nodes: [0] }],
    nodes: [{ mesh: 0 }],
    meshes: [{ primitives: [{ attributes: { POSITION: 0 } }] }],
    buffers: [{ ...(uri && { uri }), byteLength: bytes }],
    bufferViews: [{ buffer: 0, byteOffset: 0, byteLength: bytes }],
    accessors: [{ bufferView: 0, componentType: 5126, count: 3, type: "VEC3", min: [0, 0, 0], max: [1, 1, 0] }],
  };
}
const TRI = new Uint8Array(new Float32Array([0, 0, 0, 1, 0, 0, 0, 1, 0]).buffer);

/** The triangle as one GLB: a header, the JSON chunk, the binary chunk. */
function glb(): Uint8Array {
  let text = JSON.stringify(gltf(undefined, TRI.length));
  while (text.length % 4) text += " ";
  const j = new TextEncoder().encode(text);
  const out = new DataView(new ArrayBuffer(12 + 8 + j.length + 8 + TRI.length));
  out.setUint32(0, 0x46546c67, true);
  out.setUint32(4, 2, true);
  out.setUint32(8, out.byteLength, true);
  out.setUint32(12, j.length, true);
  out.setUint32(16, 0x4e4f534a, true);
  new Uint8Array(out.buffer, 20, j.length).set(j);
  out.setUint32(20 + j.length, TRI.length, true);
  out.setUint32(24 + j.length, 0x004e4942, true);
  new Uint8Array(out.buffer, 28 + j.length).set(TRI);
  return new Uint8Array(out.buffer);
}

const CSV = `name,note,count\r\nshop,"cart, checkout",3\r\nblog,"says ""hi""\non two lines",12\r\nwiki\r\n`;
const TSV = `name\tnote\nshop\t"not quoted"\n`;

test("3D models and tables have a preview", async ({ page }) => {
  // the files read as they are, at the project's raw address or the API's
  const reads: string[] = [];
  page.on("request", (r) => {
    const url = decodeURIComponent(r.url());
    if (/\/-\/raw\/|\/repository\/raw\?/.test(url)) reads.push(url);
  });
  const { web, remove } = await freshProject(page, "previews", {
    "tetra.stl": ASCII_STL,
    "part.stl": binaryStl(),
    "tetra.obj": OBJ,
    "embedded.gltf": JSON.stringify(gltf(`data:application/octet-stream;base64,${Buffer.from(TRI).toString("base64")}`, TRI.length)),
    "beside.gltf": JSON.stringify(gltf("tri.bin", TRI.length)),
    // percent-escaped, not base64: 1.0 is 00 00 80 3F, a byte past 0x7F
    "escaped.gltf": JSON.stringify(gltf(`data:application/octet-stream,${[...TRI].map((b) => `%${b.toString(16).padStart(2, "0")}`).join("")}`, TRI.length)),
    obj: "not a model: no extension\n",
    "last.csv": 'name\n""',
    "tri.bin": TRI,
    "tri.glb": glb(),
    "data.csv": CSV,
    "data.tsv": TSV,
  });
  try {
    const view = page.getByRole("radiogroup", { name: "View" });
    const model = async (name: string) => {
      await page.goto(`${web}/-/blob/main/${name}`);
      await expect(page.getByRole("img", { name: `3D view of ${name}` })).toBeVisible();
      await expect(page.getByText("Drag to turn").filter({ visible: true })).toHaveCount(1);
      await expect(page.getByText("could not be read")).toHaveCount(0);
    };
    // a text model: Preview first, its Code a click away
    await model("tetra.stl");
    await expect(view.getByRole("radio", { name: "Preview" })).toBeChecked();
    // its edges drawn, unless hidden (kept)
    const edges = page.getByRole("button", { name: "Show the edges" });
    await expect(edges).toHaveAttribute("aria-pressed", "true");
    await edges.click();
    await expect(edges).toHaveAttribute("aria-pressed", "false");
    await page.reload();
    await expect(edges).toHaveAttribute("aria-pressed", "false");
    await edges.click();
    await view.getByRole("radio", { name: "Code" }).click();
    await expect(page.locator(".blob .code")).toContainText("solid tetra");
    // a binary model: only its preview, no view to switch to
    await model("part.stl");
    await expect(view).toHaveCount(0);
    await model("tetra.obj");
    // its buffer in the file, beside it, or in one GLB: all within the page's CSP
    await model("embedded.gltf");
    await model("beside.gltf");
    await model("escaped.gltf");
    await model("tri.glb");

    // a CSV: quoted separators, quotes and line breaks; short rows filled
    await page.goto(`${web}/-/blob/main/data.csv`);
    const table = page.locator(".table-preview table");
    await expect(table.locator("th")).toHaveText(["name", "note", "count"]);
    const rows = table.locator("tbody tr");
    await expect(rows).toHaveCount(3);
    await expect(rows.nth(0).locator("td")).toHaveText(["shop", "cart, checkout", "3"]);
    await expect(rows.nth(1).locator("td").nth(1)).toHaveText('says "hi"\non two lines', { useInnerText: false });
    await expect(rows.nth(2).locator("td")).toHaveText(["wiki", "", ""]);
    await view.getByRole("radio", { name: "Code" }).click();
    await expect(page.locator(".blob .code")).toContainText("cart, checkout");
    // a last row of one empty quoted field, no line break after it
    await page.goto(`${web}/-/blob/main/last.csv`);
    await expect(page.locator(".table-preview tbody tr")).toHaveCount(1);
    // a name that is only an extension's is no model
    await page.goto(`${web}/-/blob/main/obj`);
    await expect(page.locator(".blob .code")).toContainText("not a model");
    await expect(view.getByRole("radio", { name: "Preview" })).toHaveCount(0);
    // a TSV: tabs only, a quote is text
    await page.goto(`${web}/-/blob/main/data.tsv`);
    await expect(page.locator(".table-preview td")).toHaveText(["shop", '"not quoted"']);
    // its copy takes the text the table was drawn from: the file is read once
    await page.context().grantPermissions(["clipboard-read", "clipboard-write"]);
    // among the head's icons, or under ⋯ where there is no room for them (beside the tree, a phone)
    const more = page.getByRole("button", { name: "More on this file" });
    if (await more.isVisible()) {
      await more.click();
      await page.getByRole("menuitem", { name: "Copy the file's contents" }).click();
    } else await page.getByRole("button", { name: "Copy the file's contents" }).click();
    await expect.poll(() => page.evaluate(() => navigator.clipboard.readText())).toBe(TSV);
    expect(reads.filter((url) => url.endsWith("data.tsv"))).toHaveLength(1);
  } finally {
    await remove();
  }
});
