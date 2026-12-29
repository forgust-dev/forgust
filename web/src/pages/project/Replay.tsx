// Undoing a merged change, or taking a commit to another branch: a window that asks for the branch, then the
// merge request it opened (services/replay.rs). On a commit's page and on a merged merge request's.
import { useState } from "react";
import { useNavigate } from "react-router-dom";
import { useTranslation } from "react-i18next";
import { CopyPlus, Undo2 } from "lucide-react";
import { useMutation, useQueryClient } from "../../api/query";
import { api, ApiError, type S } from "../../api/client";
import { AS_TYPED, ErrorBox, Field } from "../../components/ui";
import { FormActions, FormDialog } from "../../components/FormDialog";
import { RefField } from "./Code";
import type { Ctx } from "./Project";

/** `path`: the API's address of the commit or of the merge request. `branch`: the one offered at first. */
type Replay = { ctx: Ctx; how: "revert" | "cherry_pick"; path: string; branch?: string };

export function ReplayButton(props: Replay) {
  const { t } = useTranslation("code");
  const [open, setOpen] = useState(false);
  const close = () => setOpen(false);
  const Icon = props.how === "revert" ? Undo2 : CopyPlus;
  const words = t(`replay.${props.how}`);
  return (
    <>
      <button type="button" className="btn" onClick={() => setOpen(true)}>
        <Icon size={14} /> {words}
      </button>
      <FormDialog open={open} onClose={close} title={words}>
        <ReplayForm {...props} onCancel={close} />
      </FormDialog>
    </>
  );
}

function ReplayForm({ ctx, how, path, branch, onCancel }: Replay & { onCancel: () => void }) {
  const { t } = useTranslation("code");
  const nav = useNavigate();
  const qc = useQueryClient();
  const [onto, setOnto] = useState(branch ?? "");
  const [message, setMessage] = useState("");
  const [source, setSource] = useState("");
  const go = useMutation({
    mutationFn: () => api.post<S["Replayed"]>(`${path}/${how}`, { branch: onto, message, source_branch: source }),
    onSuccess: (done) => {
      for (const key of ["branches", "mrs", "mr"]) qc.invalidateQueries({ queryKey: [key, ctx.p.id] });
      nav(`${ctx.web}/-/merge_requests/${done.merge_request}`);
    },
  });
  // the project's push rules may refuse the names Forgust gives: then they show, to write others
  const refused = go.error instanceof ApiError && go.error.status === 403;
  return (
    <form
      className="stack"
      onSubmit={(e) => {
        e.preventDefault();
        go.mutate();
      }}
    >
      <ErrorBox error={go.error} />
      <Field label={t(`replay.${how}_onto`)} hint={t("replay.hint")}>
        <RefField ctx={ctx} only="branches" value={onto} onChange={setOnto} label={t(`replay.${how}_onto`)} placeholder={t("replay.choose")} />
      </Field>
      <details className="more-rules" open={refused || undefined}>
        <summary>{t("replay.names")}</summary>
        <div className="stack">
          <Field label={t("replay.message")} hint={t("replay.empty")}>
            <textarea rows={3} value={message} onChange={(e) => setMessage(e.target.value)} />
          </Field>
          <Field label={t("replay.source")} hint={t("replay.empty")}>
            <input value={source} onChange={(e) => setSource(e.target.value)} {...AS_TYPED} />
          </Field>
        </div>
      </details>
      <FormActions label={t(`replay.${how}`)} busy={go.isPending} disabled={!onto} onCancel={onCancel} />
    </form>
  );
}
