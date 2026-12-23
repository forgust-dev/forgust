import { Suspense, useEffect, useState, type FormEvent } from "react";
import { useLocation, useNavigate } from "react-router-dom";
import { Trans, useTranslation } from "react-i18next";
import { FilePlus2, Map as MapIcon, Pencil, Trash2 } from "lucide-react";
import { qs, refLink, type S } from "../../api/client";
import { usePref } from "../../shell/theme";
import { AS_TYPED, ErrorBox, Field, ListHead, Q } from "../../components/ui";
import { applyAssayEdit, assayMessage, type AssayEdit } from "./assayToml";
import { useResolved } from "./Code";
import { CommitTarget, useCommit } from "./commitTarget";
import type { Ctx } from "./Project";
import { chunk } from "../../lazy";
import { fetchers } from "../../prefetch";
import { usePageTitle } from "../../shell/title";

// fetched while the file loads (see `Editor`); deleting a file never needs it
const editor = chunk(() => import("../../components/CodeEditor"));

/** The editor's box while it or its file loads: as large as the editor, so the commit's
 *  fields under it do not move down when it comes. */
const EditorRoom = ({ text }: { text: string }) => (
  <div className="code-editor editor-room" aria-busy="true">
    <span className="muted small">{text}</span>
  </div>
);
const CodeEditor = editor.page((m) => m.CodeEditor);

type Mode = "edit" | "new" | "delete";

/** Edit, create or delete a file and commit it, here or on a new branch with an MR. */
export function EditFile({ ctx, refAndPath, mode }: { ctx: Ctx; refAndPath: string; mode: Mode }) {
  const { t } = useTranslation("code");
  const r = useResolved(ctx, refAndPath);
  usePageTitle(mode === "new" ? t("edit.new") : r.data && t(mode === "edit" ? "edit.edit" : "edit.delete", { name: r.data.path }));
  return <Q q={r}>{(res) => <Editor ctx={ctx} res={res} mode={mode} />}</Q>;
}

function Editor({ ctx, res, mode }: { ctx: Ctx; res: S["RefResolved"]; mode: Mode }) {
  const { t } = useTranslation(["code", "common"]);
  const nav = useNavigate();
  const name = res.path.split("/").pop() ?? "";
  // a correction from the Smart View: written into assay.toml as it is loaded (or made)
  const assay = (useLocation().state as { assay?: AssayEdit } | null)?.assay;
  const [path, setPath] = useState(mode === "new" ? (assay ? "assay.toml" : res.path ? `${res.path.replace(/\/$/, "")}/` : "") : res.path);
  const [content, setContent] = useState(mode === "new" && assay ? applyAssayEdit("", assay) : "");
  const [loaded, setLoaded] = useState(mode !== "edit");
  // not words: a commit message
  const [message, setMessage] = useState(assay ? assayMessage(assay) : mode === "edit" ? `Update ${name}` : mode === "delete" ? `Delete ${name}` : "");
  const [error, setError] = useState<unknown>(null);
  const [busy, setBusy] = useState(false);
  // the commit the editor started from, pinned: a refetch of the ref must not
  // reload the text under the author nor move the head the commit is checked against
  const [base] = useState(res.commit);
  const { commit, ready, targetProps } = useCommit(ctx, res.ref, base);
  // chosen in the web IDE
  const [vim] = usePref("editor.vim", false);

  useEffect(() => {
    if (mode !== "delete") void editor.preload();
  }, [mode]);
  // the file as it is now (raw, so it is byte for byte what gets edited)
  useEffect(() => {
    if (mode !== "edit") return;
    fetchers
      .raw(ctx.p.id, base, res.path)
      .then((text) => {
        setContent(assay ? applyAssayEdit(text, assay) : text);
        setLoaded(true);
      })
      .catch(setError);
    // the correction is the one the page was opened with
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [mode, ctx.p.id, base, res.path]);
  useEffect(() => {
    if (mode === "new" && !assay) setMessage(path.split("/").pop() ? `Add ${path.split("/").pop()}` : ""); // not words: a commit message
  }, [path, mode, assay]);

  const submit = async (e: FormEvent) => {
    e.preventDefault();
    setError(null);
    setBusy(true);
    const action: S["FileAction"] =
      mode === "delete"
        ? { action: "delete", file_path: res.path }
        : mode === "new"
          ? { action: "create", file_path: path.replace(/^\/+/, ""), content }
          : { action: "update", file_path: res.path, content };
    try {
      const landed = await commit(message, [action]);
      if (landed.target === "new") {
        nav(`${ctx.web}/-/merge_requests/new${qs({ source: landed.branch, target: landed.mrTarget })}`);
      } else if (mode === "delete") {
        const dir = res.path.split("/").slice(0, -1).join("/");
        nav(refLink(ctx.web, "tree", landed.branch, dir));
      } else {
        nav(refLink(ctx.web, "blob", landed.branch, action.file_path));
      }
    } catch (err) {
      setError(err);
    } finally {
      setBusy(false);
    }
  };

  const title = mode === "new" ? t("edit.new") : t(mode === "edit" ? "edit.edit" : "edit.delete", { name });
  const Icon = mode === "edit" ? Pencil : mode === "new" ? FilePlus2 : Trash2;
  return (
    <div className="stack list-page">
      <ListHead
        title={
          <span className="row" style={{ gap: 8 }}>
            <Icon size={18} /> {title}
          </span>
        }
        sub={
          <>
            <Trans t={t} i18nKey="edit.on" values={{ ref: res.ref }} components={{ code: <code /> }} />
            {mode !== "new" && (
              <>
                {" "}
                · <code>{res.path}</code>
              </>
            )}
          </>
        }
      />
      <form className="stack editor-form" onSubmit={submit}>
        <ErrorBox error={error} />
        {assay && (
          <div className="banner info" role="note">
            <MapIcon size={16} aria-hidden />
            <span className="grow small">
              {t("edit.correction")}
            </span>
          </div>
        )}
        {mode === "new" && (
          <Field label={t("edit.path")} hint={t("edit.path_hint")}>
            <input autoFocus value={path} onChange={(e) => setPath(e.target.value)} placeholder="docs/guide.md" {...AS_TYPED} />
          </Field>
        )}
        {mode !== "delete" &&
          (loaded ? (
            <Suspense fallback={<EditorRoom text={t("edit.loading_editor")} />}>
              <CodeEditor value={content} onChange={setContent} path={mode === "new" ? path : res.path} label={t("edit.content")} autoFocus={mode === "edit"} vim={vim} />
            </Suspense>
          ) : (
            <EditorRoom text={t("edit.loading_file")} />
          ))}
        {mode === "delete" && <p>{t("edit.delete_text")}</p>}
        <Field label={t("edit.message")}>
          <textarea rows={2} value={message} onChange={(e) => setMessage(e.target.value)} />
        </Field>
        <CommitTarget {...targetProps} />
        <div className="row">
          <button className={`btn large ${mode === "delete" ? "danger" : "primary"}`} aria-busy={busy} disabled={busy || !message.trim() || (mode === "new" && !path.trim()) || !ready || !loaded}>
            {busy ? t("edit.committing") : mode === "delete" ? t("edit.delete_file") : t("edit.commit")}
          </button>
          <button type="button" className="btn large" onClick={() => nav(-1)}>
            {t("common:actions.cancel")}
          </button>
        </div>
      </form>
    </div>
  );
}
