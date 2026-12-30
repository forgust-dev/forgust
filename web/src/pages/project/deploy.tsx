/* Deploying somewhere: what waits for it, or once more what ran there before. What that takes away from there is asked
 * first, change by change. */
import { useTranslation } from "react-i18next";
import { api, refName, type S } from "../../api/client";
import { queryOptions, useQueryClient } from "../../api/query";
import { useConfirm } from "../../shell/dialog";
import { useAct, useToast } from "../../shell/toast";
import { ChangeLines, changesQuery, deployedAt, runsAt, useCommits } from "./changes";
import type { Ctx } from "./Project";

type Ran = Pick<S["Deployed"], "version" | "sha">;

/** What a deployment is called: its version, else its commit. */
export const versionOf = (d: Ran) => refName(runsAt(d));

export const jobOf = (ctx: Ctx, id: number) => queryOptions({ queryKey: ["job", ctx.p.id, id], queryFn: () => api.get<S["JobDetail"]>(`/projects/${ctx.p.id}/jobs/${id}`) });

type Asked = {
  /** The environment's name. */
  env: string;
  d: S["Deployed"];
  /** What runs there now. */
  live?: Ran | null;
  /** It waits for someone to start its job; or it ran there before, and what came since goes ("back"), or what went
   *  comes back ("forward"). */
  way: "start" | "back" | "forward";
};

export function useDeploy(ctx: Ctx) {
  const { t } = useTranslation(["mergeRequests", "common"]);
  const qc = useQueryClient();
  const confirm = useConfirm();
  const toast = useToast();
  const commits = useCommits();
  const act = useAct(() => {
    for (const key of ["environment", "environments", "job"]) void qc.invalidateQueries({ queryKey: [key, ctx.p.id] });
  });

  /** What it takes away and what it brings, those that count first: what goes, unless it brings back what went. */
  const says = async (env: string, d: Ran, live: Ran, forward: boolean) => {
    const [from, to] = forward ? [live, d] : [d, live];
    // git may no longer have one of the two: nothing is said
    const c = await qc.fetchQuery(changesQuery(ctx, to.sha, from.sha)).catch(() => undefined);
    if (!c || !(c.commits || c.behind)) return { takes: 0 };
    const first = c.commits
      ? t(c.behind ? (forward ? "decide.brings_takes" : "decide.takes_brings") : forward ? "decide.brings_to" : "decide.takes", { count: c.commits, env, others: commits(c.behind, 0) })
      : t(forward ? "decide.takes" : "decide.brings_to", { count: c.behind, env });
    return {
      takes: forward ? c.behind : c.commits,
      said: (
        <>
          <p>{first}</p>
          <ChangeLines web={ctx.web} c={c} from={deployedAt(from)} to={deployedAt(to)} most={3} apart />
        </>
      ),
    };
  };

  /** True once it is on its way. */
  return async ({ env, d, live, way }: Asked) => {
    const version = versionOf(d);
    const { takes, said } = live && live.sha !== d.sha ? await says(env, d, live, way === "forward") : { takes: 0, said: undefined };
    if (way === "start") {
      // what its job asks first: a job that can't be read is not started
      const job = await qc.fetchQuery(jobOf(ctx, d.build_id!)).catch(toast.error);
      if (!job) return false;
      const asks = job.manual_confirmation;
      if (asks || takes > 0) {
        const body = (
          <>
            {asks && <p>{asks}</p>}
            {takes > 0 && said}
          </>
        );
        if (!(await confirm({ title: t("decide.deploy_title", { version, env }), body, action: t("decide.deploy_action", { version }) }))) return false;
      }
      return act(() => api.post(`/projects/${ctx.p.id}/jobs/${d.build_id}/play`), t("decide.deploying", { version, env }));
    }
    const back = way === "back";
    const body = (
      <>
        {live && <p>{t("decide.job_again", { live: versionOf(live), version })}</p>}
        {said}
      </>
    );
    const title = t(back ? "decide.back_title" : "decide.again_title", { version, env });
    if (!(await confirm({ title, body, action: t(back ? "decide.back_action" : "decide.again_action", { version }) }))) return false;
    return act(() => api.post(`/projects/${ctx.p.id}/environments/${d.environment_id}/deployments/${d.iid}/again`), t(back ? "decide.going_back" : "decide.deploying", { version, env }));
  };
}
