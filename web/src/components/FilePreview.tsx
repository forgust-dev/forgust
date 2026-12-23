// A file's Preview beside its Code (Code.tsx, BlobView), for what is not Markdown: a 3D model, a
// table, drawn here from the raw file. The server says which a file has (`preview`, api/repo.rs),
// as it renders Markdown's (`markdown_html`). FOR-48.
import { memo } from "react";
import { useTranslation } from "react-i18next";
import { useQuery } from "@tanstack/react-query";
import { nameOf, refLink, type S } from "../api/client";
import { chunk, useChunk } from "../lazy";
import { fetchers, rawQuery } from "../prefetch";
import { Empty, Q, Spinner } from "./ui";
import { withWords } from "../i18n";

/** A file's Preview other than Markdown's, as the server says it has one (`preview`): a model or a
 *  table, of the file at `path` in a commit of the project (`pid`, its pages under `web`). */
export function FilePreview({ preview, pid, web, commit, path }: { preview: S["FilePreview"]; pid: number; web: string; commit: string; path: string }) {
  return preview.kind === "model" ? (
    <ModelPreview pid={pid} web={web} commit={commit} path={path} format={preview.format} />
  ) : (
    <TablePreview pid={pid} commit={commit} path={path} sep={preview.delimiter === "tab" ? "\t" : ","} />
  );
}

// three.js is about 600 kB: loaded only once a model is opened
const modelCode = chunk(withWords(["code"], () => import("./ModelView")));

/** A 3D model turned and zoomed with the pointer. A glTF's own files (buffers, textures) are
 *  looked up beside it at its raw address, within its commit's. */
function ModelPreview({ pid, web, commit, path, format }: { pid: number; web: string; commit: string; path: string; format: S["ModelFormat"] }) {
  const { t } = useTranslation("code");
  const viewer = useChunk(modelCode);
  const bytes = useQuery({
    queryKey: ["raw-bytes", pid, commit, path],
    // the page left before they came (another file opened), the download stops
    queryFn: ({ signal }) => fetchers.rawBytes(pid, commit, path, signal),
    staleTime: Infinity,
    // not kept: up to 50 MB, the viewer's own once it has drawn them
    gcTime: 0,
  });
  if (viewer === null) return <Empty>{t("preview.viewer_failed")}</Empty>;
  if (viewer === undefined) return <Spinner />;
  return <Q q={bytes}>{(data) => <viewer.ModelView data={data} url={refLink(web, "raw", commit, path)} root={refLink(web, "raw", commit)} format={format} name={nameOf(path)} />}</Q>;
}

/** The rows a table shows at most: past them, the code has the rest. */
const MAX_ROWS = 1000;

/** A file's text as rows, by its separator: the same function each time, so that a table's text
 *  is parsed once (`select`), not each time the table is drawn. */
const rowsOf = { ",": (s: string) => parseDelimited(s, ","), "\t": (s: string) => parseDelimited(s, "\t") };

/** A CSV or TSV file as a table, its first row the head. Up to a thousand rows, not drawn again
 *  while the page around it changes (a folder opened in the tree, a copy). */
const TablePreview = memo(function TablePreview({ pid, commit, path, sep }: { pid: number; commit: string; path: string; sep: "," | "\t" }) {
  const { t } = useTranslation("code");
  // the file's text, which its copy takes too (Code.tsx): fetched once for both (decoded as
  // UTF-8, a byte order mark dropped)
  const table = useQuery({ ...rawQuery(pid, commit, path), select: rowsOf[sep] });
  return (
    <Q q={table}>
      {(rows) => {
        if (rows.length === 0) return <Empty>{t("preview.empty")}</Empty>;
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
                {t("preview.first_rows", { count: MAX_ROWS, total: body.length })}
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
