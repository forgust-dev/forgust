// A file's Preview beside its Code (Code.tsx, BlobView), for what is not Markdown: a 3D model, a
// table, drawn here from the raw file. The server says which a file has (`preview`, api/repo.rs),
// as it renders Markdown's (`markdown_html`). FOR-48.
import { memo } from "react";
import { useQuery } from "@tanstack/react-query";
import { plural, type S } from "../api/client";
import { chunk, useChunk } from "../lazy";
import { Empty, Q, Spinner } from "./ui";

/** A file's bytes at a commit (`url`, its raw address there), fetched once and made into what
 *  `read` makes of them (`as` names it): what the cache keeps, not the bytes. */
function useRawFile<T>(url: string, as: string, read: (data: ArrayBuffer) => T, keep = true) {
  return useQuery({
    queryKey: ["raw-file", as, url],
    // the page left before it came (another file opened), the download stops
    queryFn: ({ signal }) =>
      fetch(url, { credentials: "same-origin", signal })
        .then((r) => (r.ok ? r.arrayBuffer() : Promise.reject(new Error(`could not load the file (${r.status})`))))
        .then(read),
    staleTime: Infinity,
    // not kept: a model's bytes (up to 50 MB), the viewer's own once it has drawn them
    ...(keep ? {} : { gcTime: 0 }),
  });
}

/** A file's Preview other than Markdown's, as the server says it has one (`preview`): a model or a
 *  table. `url` is the file's raw address at a commit, `root` that commit's (`refLink`). */
export function FilePreview({ preview, url, root, name }: { preview: S["FilePreview"]; url: string; root: string; name: string }) {
  return preview.kind === "model" ? <ModelPreview url={url} root={root} format={preview.format} name={name} /> : <TablePreview url={url} sep={preview.delimiter === "tab" ? "\t" : ","} />;
}

// three.js is about 600 kB: loaded only once a model is opened
const modelCode = chunk(() => import("./ModelView"));

/** A 3D model turned and zoomed with the pointer. `url` is its raw address at a commit, which
 *  a glTF's own files (buffers, textures) are looked up beside, under `root`. */
function ModelPreview({ url, root, format, name }: { url: string; root: string; format: S["ModelFormat"]; name: string }) {
  const viewer = useChunk(modelCode);
  const bytes = useRawFile(url, "bytes", (data) => data, false);
  if (viewer === null) return <Empty>The 3D viewer could not be loaded. Reload the page to try again.</Empty>;
  if (viewer === undefined) return <Spinner />;
  return <Q q={bytes}>{(data) => <viewer.ModelView data={data} url={url} root={root} format={format} name={name} />}</Q>;
}

/** The rows a table shows at most: past them, the code has the rest. */
const MAX_ROWS = 1000;

/** A CSV or TSV file as a table, its first row the head. Up to a thousand rows, not drawn again
 *  while the page around it changes (a folder opened in the tree, a copy). */
const TablePreview = memo(function TablePreview({ url, sep }: { url: string; sep: "," | "\t" }) {
  // parsed once, and kept so (decoded as UTF-8, a byte order mark dropped)
  const table = useRawFile(url, `rows${sep}`, (data) => parseDelimited(new TextDecoder().decode(data), sep));
  return (
    <Q q={table}>
      {(rows) => {
        if (rows.length === 0) return <Empty>This file is empty.</Empty>;
        const [head, ...body] = rows;
        const width = Math.max(...rows.slice(0, MAX_ROWS + 1).map((r) => r.length));
        const cells = (r: string[]) => Array.from({ length: width }, (_, i) => r[i] ?? "");
        return (
          <div className="markdown blob-body table-preview">
            <table>
              <thead>
                <tr>
                  {cells(head).map((c, i) => (
                    <th key={i}>{c}</th>
                  ))}
                </tr>
              </thead>
              <tbody>
                {body.slice(0, MAX_ROWS).map((r, i) => (
                  <tr key={i}>
                    {cells(r).map((c, j) => (
                      <td key={j}>{c}</td>
                    ))}
                  </tr>
                ))}
              </tbody>
            </table>
            {body.length > MAX_ROWS && (
              <p className="small muted">
                The first {plural(MAX_ROWS, "row")} of {body.length.toLocaleString()}: the Code view has them all.
              </p>
            )}
          </div>
        );
      }}
    </Q>
  );
});

/**
 * The rows of a CSV (RFC 4180: a field in double quotes may hold the separator, line breaks and
 * `""` for a quote) or a TSV (no quoting: a tab or a line break always ends a field). Line breaks
 * are `\n` or `\r\n`; a last empty line is no row.
 */
function parseDelimited(s: string, sep: "," | "\t"): string[][] {
  const rows: string[][] = [];
  let row: string[] = [];
  let field = "";
  // something read on this row, if only `""`: it is a row
  let started = false;
  let i = 0;
  const endRow = () => {
    row.push(field);
    rows.push(row);
    row = [];
    field = "";
    started = false;
  };
  while (i < s.length) {
    const c = s[i];
    if (c !== "\n" && c !== "\r") started = true;
    if (sep === "," && c === '"' && field === "") {
      // a quoted field: up to the quote not doubled
      i++;
      while (i < s.length) {
        if (s[i] === '"') {
          if (s[i + 1] === '"') {
            field += '"';
            i += 2;
            continue;
          }
          i++;
          break;
        }
        field += s[i++];
      }
      continue;
    }
    if (c === sep) {
      row.push(field);
      field = "";
      i++;
    } else if (c === "\n" || (c === "\r" && s[i + 1] === "\n")) {
      endRow();
      i += c === "\r" ? 2 : 1;
    } else {
      field += c;
      i++;
    }
  }
  if (started) endRow();
  return rows;
}
