import { useState } from "react";
import { Link } from "react-router-dom";
import { Trans, useTranslation } from "react-i18next";
import { TriangleAlert } from "lucide-react";
import { keepPreviousData, useQuery } from "../api/query";
import { api, qs, shortPin, type S } from "../api/client";
import { ago, moment } from "../words";
import { Badge, Card, Empty, Pager, Q, SearchField, StateBadge, useDebounced, useListed } from "../components/ui";

// The actions and functions pipelines use, and in which projects. Nothing is set here: where they
// may come from is in the configuration file.

const PER_PAGE = 50;

export function AdminActions() {
  const { t } = useTranslation("admin");
  const [search, setSearch] = useState("");
  const [page, setPage] = useState(1);
  const term = useDebounced(search, 250);
  const q = useQuery({
    queryKey: ["admin-actions", term, page],
    queryFn: () => api.get<S["ActionsInUse"]>(`/admin/actions${qs({ search: term, page, per_page: PER_PAGE })}`),
    placeholderData: keepPreviousData,
  });
  const listed = useListed(q, term);
  return (
    <div className="stack">
      <div className="list-toolbar">
        <SearchField
          value={search}
          onChange={(v) => {
            setSearch(v);
            setPage(1);
          }}
          placeholder={t("actions.search")}
        />
      </div>
      <Q q={q}>
        {(r) => (
          <>
            <Sources r={r} />
            {r.actions.length === 0 ? (
              <Empty>{listed ? t("actions.none_found", { term: listed }) : t("actions.none", { days: r.kept_days })}</Empty>
            ) : (
              <>
                <p className="small muted">{t("actions.about", { days: r.kept_days })}</p>
                <table className="table small phone-rows">
                  <thead>
                    <tr>
                      <th>{t("actions.action")}</th>
                      <th>{t("actions.projects")}</th>
                      <th>{t("actions.last_used")}</th>
                    </tr>
                  </thead>
                  <tbody>
                    {r.actions.map((a) => (
                      <ActionRow key={`${a.kind} ${a.reference} ${a.url ?? ""}`} a={a} />
                    ))}
                  </tbody>
                </table>
              </>
            )}
            <Pager q={q} page={page} count={r.actions.length} perPage={PER_PAGE} onPage={setPage} />
          </>
        )}
      </Q>
    </div>
  );
}

function Sources({ r }: { r: S["ActionsInUse"] }) {
  const { t } = useTranslation("admin");
  return (
    <Card title={t("actions.sources")}>
      <dl className="facts-bar">
        <div>
          <dt>
            <Trans t={t} i18nKey="actions.default" components={{ code: <code /> }} />
          </dt>
          <dd className={r.default_source ? "mono admin-action-name" : undefined}>{r.default_source || t("actions.no_default")}</dd>
        </div>
        <div>
          <dt>{t("actions.allowed")}</dt>
          <dd className={r.allowed_sources.length ? "mono admin-action-name" : undefined}>{r.allowed_sources.join(", ") || t("actions.any")}</dd>
        </div>
      </dl>
      <p className="small muted">
        <Trans t={t} i18nKey="actions.set_in" components={{ code: <code /> }} />
      </p>
    </Card>
  );
}

function ActionRow({ a }: { a: S["ActionInUse"] }) {
  const { t } = useTranslation("admin");
  // up to a hundred projects a row: drawn once asked for
  const [open, setOpen] = useState(false);
  const more = a.projects - a.used_by.length;
  return (
    <tr>
      <td>
        <span className="mono admin-action-name">{a.reference}</span> <Badge>{t(`actions.kinds.${a.kind}`)}</Badge>{" "}
        {!a.allowed && (
          <StateBadge tone="warn" icon={TriangleAlert} title={t("actions.not_allowed_about")}>
            {t("actions.not_allowed")}
          </StateBadge>
        )}
        {a.url && (
          <div>
            <a className="muted admin-action-name" href={a.url} target="_blank" rel="noreferrer">
              {a.url}
            </a>
          </div>
        )}
      </td>
      <td className="admin-action-used">
        <details onToggle={(e) => setOpen(e.currentTarget.open)}>
          <summary>{t("words.projects_count", { count: a.projects })}</summary>
          {open && (
            <ul className="admin-action-projects">
              {a.used_by.map((p) => (
                <li key={p.id}>
                  <Link to={`/${p.full_path}`}>{p.full_path}</Link>{" "}
                  <span className="sha" title={p.digest}>
                    {shortPin(p.digest)}
                  </span>{" "}
                  <span className="muted" title={moment(p.last_used_at)}>
                    {ago(p.last_used_at)}
                  </span>
                </li>
              ))}
              {more > 0 && <li className="muted">{t("actions.more", { count: more })}</li>}
            </ul>
          )}
        </details>
      </td>
      <td className="muted nowrap" data-label={t("actions.last_used")} title={moment(a.last_used_at)}>
        {ago(a.last_used_at)}
      </td>
    </tr>
  );
}
