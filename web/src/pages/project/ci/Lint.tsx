import { Suspense, useEffect, useState } from "react";
import { Link, useSearchParams } from "react-router-dom";
import { useTranslation } from "react-i18next";
import { CircleCheck, CircleX, TriangleAlert } from "lucide-react";
import { useQuery } from "../../../api/query";
import { api, refLink, type S } from "../../../api/client";
import { rawQuery } from "../../../prefetch";
import { chunk } from "../../../lazy";
import { EditorRoom } from "../../../components/EditorRoom";
import { Select } from "../../../components/controls";
import { Card, Commands, ErrorBox, ListHead, Q, StateBadge, useDebounced } from "../../../components/ui";
import type { Ctx } from "../Project";
import { useBranches } from "../Code";

const editor = chunk(() => import("../../../components/CodeEditor"));
const CodeEditor = editor.page((m) => m.CodeEditor);

const DIR = ".forgust/workflows/";
/** What is checked when the branch has no workflow yet, to start from. */
const STARTER = "name: CI\non:\n  push:\n  merge_request:\njobs:\n  test:\n    image: alpine\n    steps:\n      - run: echo hello\n"; // not words: a workflow
/** What editors read the format from (yaml-language-server). */
const SCHEMA_LINE = `# yaml-language-server: $schema=${location.origin}/-/schemas/workflow.json`; // not words: a comment editors read

type Linted = S["LintedWorkflow"];

/** The workflows of a branch, checked, and an editor that checks a change before it is committed. */
export function LintPage({ ctx }: { ctx: Ctx }) {
  const { t } = useTranslation("ci");
  const branches = useBranches(ctx);
  // the branch and the file are in the address: a link leads to a file's errors
  const [params, setParams] = useSearchParams();
  const gitRef = params.get("ref") ?? ctx.p.default_branch ?? "main";
  const go = (to: { ref: string; file: string }) => setParams(to, { replace: true });
  useEffect(() => void editor.preload(), []);
  const q = useQuery({
    queryKey: ["workflow-lint", ctx.p.id, gitRef],
    // an empty repository has no branch to name
    queryFn: () => api.post<S["WorkflowLint"]>(`/projects/${ctx.p.id}/workflow_lint`, ctx.p.empty_repo ? {} : { ref: gitRef }),
  });
  const refs = (branches.data ?? []).map((b) => ({ value: b.name, label: b.name }));
  if (!refs.some((r) => r.value === gitRef)) refs.unshift({ value: gitRef, label: gitRef });
  return (
    <div className="stack list-page">
      <ListHead title={t("lint.title")} sub={t("lint.sub")} />
      <Q q={q}>
        {(lint) => {
          const asked = params.get("file");
          const shown = lint.workflows.find((w) => w.file === asked) ?? lint.workflows.find((w) => w.errors.length) ?? lint.workflows[0];
          const file = shown?.file ?? `${DIR}ci.yml`;
          return (
            <>
              <div className="row wrap">
                <Select className="lint-pick" label={t("run.ref")} value={gitRef} onChange={(ref) => go({ ref, file })} options={refs} />
                {lint.workflows.length > 0 && (
                  <Select
                    className="lint-pick"
                    label={t("lint.file")}
                    value={file}
                    onChange={(f) => go({ ref: gitRef, file: f })}
                    options={lint.workflows.map((w) => ({ value: w.file, label: w.file.slice(DIR.length), hint: w.errors.length ? t("lint.errors", { count: w.errors.length }) : undefined }))}
                  />
                )}
                {shown && (
                  <Link className="small" to={refLink(ctx.web, "blob", gitRef, file)}>
                    {t("lint.see_file")}
                  </Link>
                )}
              </div>
              {/* not by its commit: a push meanwhile keeps what is typed */}
              <Checked
                key={`${gitRef} ${file}`}
                ctx={ctx}
                gitRef={gitRef}
                sha={shown ? lint.sha : null}
                file={file}
                committed={shown}
                // the address keeps the file: the one shown first changes with what is pushed
                onType={() => asked !== file && go({ ref: gitRef, file })}
              />
            </>
          );
        }}
      </Q>
      <Card title={t("lint.editor_title")}>
        <p>{t("lint.editor_text")}</p>
        <Commands text={SCHEMA_LINE} />
      </Card>
    </div>
  );
}

/** A file in the editor, and what the server says of its text as it is typed. `sha`: null for one that isn't there yet;
 *  `committed`: what it said of the one that is. */
function Checked({ ctx, gitRef, sha, file, committed, onType }: { ctx: Ctx; gitRef: string; sha: string | null | undefined; file: string; committed: Linted | undefined; onType: () => void }) {
  const { t } = useTranslation(["ci", "code"]);
  const source = useQuery({ ...rawQuery(ctx.p.id, sha ?? "", file), enabled: !!sha });
  const [typed, setTyped] = useState<string>();
  const [goTo, setGoTo] = useState<{ line: number; column: number }>();
  const type = (text: string) => {
    setTyped(text);
    onType();
  };
  const text = typed ?? (sha ? source.data : STARTER);
  const content = useDebounced(text, 300);
  const asCommitted = !!committed && content === source.data;
  const q = useQuery({
    queryKey: ["workflow-lint", ctx.p.id, gitRef, file, content],
    queryFn: () => api.post<S["WorkflowLint"]>(`/projects/${ctx.p.id}/workflow_lint`, { ref: ctx.p.empty_repo ? undefined : gitRef, file, content }),
    enabled: !asCommitted && content !== undefined,
    placeholderData: (before) => before ?? (committed && { sha, workflows: [committed] }),
    // one per pause in the typing: none is worth keeping
    gcTime: 0,
  });
  const room = <EditorRoom text={t("code:edit.loading_editor")} />;
  return (
    <>
      <div className="editor-form lint-editor">
        {source.error ? (
          <ErrorBox error={source.error} />
        ) : text === undefined ? (
          room
        ) : (
          <Suspense fallback={room}>
            <CodeEditor value={text} onChange={type} path={file} label={t("lint.content")} goTo={goTo} />
          </Suspense>
        )}
      </div>
      {asCommitted ? <Result w={committed} onGoTo={setGoTo} /> : <Q q={q}>{(r) => <Result w={r.workflows[0]} onGoTo={setGoTo} />}</Q>}
    </>
  );
}

function Result({ w, onGoTo }: { w: Linted | undefined; onGoTo: (at: { line: number; column: number }) => void }) {
  const { t } = useTranslation("ci");
  if (!w) return null;
  const rows = [...w.errors.map((p) => ({ p, error: true })), ...w.warnings.map((p) => ({ p, error: false }))];
  return (
    <section className="stack" aria-label={t("lint.result")} aria-live="polite">
      <div className="row wrap">
        {w.errors.length > 0 ? (
          <StateBadge tone="danger" icon={CircleX}>
            {t("lint.errors", { count: w.errors.length })}
          </StateBadge>
        ) : (
          <StateBadge tone="ok" icon={CircleCheck}>
            {t("lint.valid")}
          </StateBadge>
        )}
        {w.warnings.length > 0 && (
          <StateBadge tone="warn" icon={TriangleAlert}>
            {t("lint.warnings", { count: w.warnings.length })}
          </StateBadge>
        )}
      </div>
      {rows.length > 0 && (
        <ul className="lint-problems">
          {rows.map(({ p, error }, i) => (
            <li key={i}>
              {error ? <CircleX size={15} color="var(--danger)" aria-label={t("lint.error")} /> : <TriangleAlert size={15} color="var(--warn)" aria-label={t("lint.warning")} />}
              <button type="button" className="link-btn mono" title={t("lint.go_to", { line: p.line })} onClick={() => onGoTo({ line: p.line, column: p.column })}>
                {`${p.line}:${p.column}`}
              </button>
              <div>
                {p.message}
                {p.path && <div className="muted small mono">{p.path}</div>}
              </div>
            </li>
          ))}
        </ul>
      )}
    </section>
  );
}
