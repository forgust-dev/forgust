import { Link, useSearchParams } from "react-router-dom";
import { useQuery } from "@tanstack/react-query";
import { useTranslation } from "react-i18next";
import { ArrowUp, Download, File, Folder } from "lucide-react";
import { api, ApiError, qs, type S } from "../../../api/client";
import { size } from "../../../words";
import { Empty, ListHead, Q } from "../../../components/ui";
import type { Ctx } from "../Project";

/** A job's artifacts archive, folder by folder; files open (text) or download. */
export function ArtifactBrowser({ ctx, jobId }: { ctx: Ctx; jobId: number }) {
  const { t } = useTranslation("ci");
  const [params] = useSearchParams();
  const path = params.get("path") ?? "";
  const base = `/projects/${ctx.p.id}/jobs/${jobId}/artifacts`;
  const q = useQuery({ queryKey: ["artifacts", ctx.p.id, jobId, path], queryFn: () => api.get<S["ArtifactListing"]>(`${base}/tree${qs({ path })}`) });
  const here = `${ctx.web}/-/jobs/${jobId}/artifacts`;
  const parts = path.split("/").filter(Boolean);
  const up = parts.length > 0 ? parts.slice(0, -1).join("/") : null;
  // no archive: the job kept no files, and there is nothing to browse or download
  const none = q.error instanceof ApiError && q.error.status === 404 && !path;
  if (none)
    return (
      <div className="stack list-page">
        <ListHead title={t("artifacts_title")} sub={<Link to={`${ctx.web}/-/jobs/${jobId}`}>{t("artifacts.job", { id: jobId })}</Link>} />
        <Empty>{t("artifacts.none")}</Empty>
      </div>
    );
  return (
    <div className="stack list-page">
      <ListHead
        title={t("artifacts_title")}
        sub={
          <span className="row wrap" style={{ gap: 4 }}>
            <Link to={`${ctx.web}/-/jobs/${jobId}`}>{t("artifacts.job", { id: jobId })}</Link>
            <span className="faint">/</span>
            <Link to={here}>{t("artifacts.archive")}</Link>
            {parts.map((p, i) => (
              <span key={i} className="row" style={{ gap: 4 }}>
                <span className="faint">/</span>
                <Link to={`${here}${qs({ path: `${parts.slice(0, i + 1).join("/")}/` })}`}>{p}</Link>
              </span>
            ))}
          </span>
        }
      >
        <a className="btn small" href={`/api/v1${base}`}>
          <Download size={13} /> {t("artifacts.download_all")}
        </a>
      </ListHead>
      <Q q={q}>
        {(d) =>
          d.entries.length === 0 ? (
            <Empty>{t("artifacts.empty")}</Empty>
          ) : (
            <div className="list rows" aria-label={t("artifacts.files")}>
              {up != null && (
                <Link className="item" to={`${here}${qs({ path: up ? `${up}/` : undefined })}`}>
                  <ArrowUp size={15} className="faint" /> ..
                </Link>
              )}
              {d.entries.map((e) =>
                e.dir ? (
                  <Link key={e.path} className="item" to={`${here}${qs({ path: e.path })}`}>
                    <Folder size={15} className="ic-folder" />
                    <span className="grow ellipsis">{e.name}</span>
                  </Link>
                ) : (
                  <a key={e.path} className="item" href={`/api/v1${base}/file${qs({ path: e.path })}`} target="_blank" rel="noreferrer">
                    <File size={15} className="faint" />
                    <span className="grow ellipsis">{e.name}</span>
                    <span className="faint small">{size(e.size)}</span>
                  </a>
                ),
              )}
              {d.truncated && <div className="item muted small">{t("artifacts.truncated")}</div>}
            </div>
          )
        }
      </Q>
    </div>
  );
}
