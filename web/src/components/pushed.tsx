// What the pages of a project's registries share: its images and charts (Registry.tsx), its packages (Packages.tsx).
import { useEffect, useState, type ReactNode } from "react";
import type { LucideIcon } from "lucide-react";
import { Link, useLocation, useNavigate } from "react-router-dom";
import { Trans, useTranslation } from "react-i18next";
import { api, type S } from "../api/client";
import { useQueryClient } from "../api/query";
import type { Ctx } from "../pages/project/Project";
import { useConfirm } from "../shell/dialog";
import { useToast } from "../shell/toast";
import { ago, moment } from "../words";
import { FormDialog } from "./FormDialog";
import { UserLink } from "./ui";

type Image = S["TaggedImage"];

/** The history entry of the window opened from the list itself: closing it goes back to that one. */
export const OVER_LIST = "over-list";

/** The window that says how to push one (`/new`), over the list. `holds`: whether the list has any, once known. */
export function usePushWindow(list: string, asked: boolean, can: boolean, holds?: boolean) {
  const nav = useNavigate();
  const overList = useLocation().state === OVER_LIST;
  // closed, the list is as it was: its own address again, not once more in the history
  const onClose = () => (overList ? nav(-1) : nav(list, { replace: true }));
  // while there is none, the page itself says how to push one: no window over it, then or once one comes;
  // nor for who may not push
  const instead = asked && holds !== undefined && !(can && holds);
  useEffect(() => {
    if (instead) nav(list, { replace: true });
  }, [instead, list, nav]);
  return { open: asked && can && !!holds, onClose };
}

export function PushWindow({ open, onClose, title, children }: { open: boolean; onClose: () => void; title: string; children: ReactNode }) {
  const { t } = useTranslation("common");
  return (
    <FormDialog open={open} onClose={onClose} title={title}>
      <div className="registry-push">
        {children}
        <div className="modal-actions">
          <button type="button" className="btn primary" onClick={onClose}>
            {t("form_dialog.done")}
          </button>
        </div>
      </div>
    </FormDialog>
  );
}

/** Deletes what a page shows, once asked, then leaves. From then on (`going`) the page asks no more for
 *  what is gone. */
export function useRemove(projectId: number) {
  const nav = useNavigate();
  const confirm = useConfirm();
  const toast = useToast();
  const qc = useQueryClient();
  const [going, setGoing] = useState(false);
  /** `what`: its address under the project's; `to`: where it leaves for. */
  const remove = async (what: string, to: string, asks: Parameters<typeof confirm>[0], done: string) => {
    if (!(await confirm({ ...asks, danger: true }))) return;
    setGoing(true);
    try {
      await api.del(`/projects/${projectId}/${what}`);
      toast.ok(done);
      nav(to);
      qc.invalidateQueries({ queryKey: ["registry", projectId] });
    } catch (e) {
      setGoing(false);
      toast.error(e);
    }
  };
  return { going, remove };
}

/** What was pushed last, and when: the date at the row's end, or among its facts on a phone. */
export const RowTime = ({ at }: { at: string }) => (
  <span className="row-time" title={moment(at)}>
    {ago(at)}
  </span>
);

/** Who pushed it, or the job that did. */
export function PushedBy({ ctx, of }: { ctx: Ctx; of: Pick<Image, "job_id" | "job_name" | "pushed_by"> }) {
  const { t } = useTranslation("project");
  if (of.job_id != null)
    return (
      <span>
        <Trans t={t} i18nKey="registry.by_job" values={{ job: of.job_name }} components={{ to: <Link to={`${ctx.web}/-/jobs/${of.job_id}`} /> }} />
      </span>
    );
  if (!of.pushed_by) return null;
  return (
    <span>
      <Trans t={t} i18nKey="registry.by" values={{ name: of.pushed_by }} components={{ to: <UserLink username={of.pushed_by} /> }} />
    </span>
  );
}

/** The commit it is of, by its sha; by its title beside a tag that says the sha already. */
export function OfCommit({ ctx, of, said }: { ctx: Ctx; of: Pick<Image, "sha" | "commit_title">; said?: boolean }) {
  if (!of.sha) return null;
  const to = `${ctx.web}/-/commit/${of.sha}`;
  if (said && of.commit_title)
    return (
      <span>
        <Link to={to}>{of.commit_title}</Link>
      </span>
    );
  return (
    <Link className="sha" to={to} title={of.commit_title ?? undefined}>
      {of.sha.slice(0, 8)}
    </Link>
  );
}

export function Fact({ icon: Icon, name, children }: { icon: LucideIcon; name: string; children: ReactNode }) {
  return (
    <div>
      <dt>
        <Icon size={14} aria-hidden /> {name}
      </dt>
      <dd>{children}</dd>
    </div>
  );
}
