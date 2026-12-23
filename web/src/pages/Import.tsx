import { useMemo, useState, type FormEvent } from "react";
import { Link, useNavigate, useParams } from "react-router-dom";
import type { TFunction } from "i18next";
import { Trans, useTranslation } from "react-i18next";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { AlertTriangle, ArrowRight, CheckCircle2, ChevronDown, ChevronUp, ChevronsRight, CircleDashed, CircleSlash, CircleX, Download, ExternalLink, Loader2, Lock, Plus, RotateCcw, Archive } from "lucide-react";
import { api, type S } from "../api/client";
import { ago, size as sizeOf } from "../words";
import { AS_TYPED, Empty, ErrorBox, Field, FieldGroup, ListHead, PasswordInput, Q, SearchField, Section, StateBadge, useDebounced } from "../components/ui";
import { Choices, Segmented, Select, Suggest } from "../components/controls";
import { Steps } from "../components/FormDialog";
import { Visibility, VisibilityBadge } from "../components/visibility";
import { useSession } from "../session";
import { useAct } from "../shell/toast";
import { useConfirm } from "../shell/dialog";
import { composing } from "../shell/platform";
import { useGroups } from "../prefetch";

type Kind = S["ImportSource"];
type Mode = "one" | "many";

const ACTIVE = ["planning", "running"];

type Words = TFunction<"import">;

/** An import's steps: the first two on the page that starts one, the others on its own. */
const stepNames = (t: Words) => [t("step.source"), t("step.projects"), t("step.review"), t("step.import")];

/** The forges to import from (names, public instances, minimum versions), from the server. */
const useSources = () => useQuery({ queryKey: ["import-sources"], queryFn: () => api.get<S["SourceInfo"][]>("/imports/sources"), staleTime: Infinity });

/** A source's name, while the list loads too. */
function useSourceName() {
  const sources = useSources();
  return (k: string) => sources.data?.find((s) => s.id === k)?.name ?? k;
}

/** An import's state, in words. */
const statusText = (t: Words, status: string) => t(`status.${status as "running"}`, { defaultValue: status });

/** What comes along: each with the key of its hint (`what_hint`), when it has one. */
const OPTIONS = [
  ["merge_requests", "merge_requests"],
  ["issues", "issues"],
  ["labels", null],
  ["lfs", "lfs"],
  ["variables", "owners"],
  ["protected_branches", "owners"],
  ["members", "members"],
  ["mirror", "mirror"],
  ["smart_view", "smart_view"],
] as const satisfies readonly (readonly [keyof S["Options"], string | null])[];

const ALL_OPTIONS: S["Options"] = { issues: true, merge_requests: true, labels: true, lfs: true, variables: true, protected_branches: true, members: true, mirror: false, smart_view: true };

/** Where an http(s) address points (`https://www.github.com/a/b` → github.com). */
const parseUrl = (raw: string): { origin: string; host: string } | null => {
  const text = raw.trim();
  if (!/^https?:\/\//i.test(text)) return null;
  try {
    const u = new URL(text);
    return { origin: u.origin, host: u.host.replace(/^www\./, "") };
  } catch {
    return null;
  }
};

const hostOf = (u: string) => parseUrl(u)?.host ?? u;

/** Where the source and its token are, as the form holds them. */
type Conn = { source: Kind; url: string; token: string };

export function ImportPage() {
  const { t } = useTranslation("import");
  const nav = useNavigate();
  const sources = useSources();
  const [source, setSource] = useState<Kind>("gitlab");
  const [url, setUrl] = useState("https://gitlab.com");
  const [token, setToken] = useState("");
  const [mode, setMode] = useState<Mode>("one");
  const [path, setPath] = useState("");
  // what the first step found: one project, or the source to list projects from
  const [found, setFound] = useState<S["SourceProject"] | null>(null);
  const [connected, setConnected] = useState<S["Connected"] | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<unknown>(null);
  const info = sources.data?.find((s) => s.id === source);
  const conn: Conn = { source, url, token };

  const pickSource = (k: Kind) => {
    setSource(k);
    const d = sources.data?.find((s) => s.id === k)?.default_url;
    if (d) setUrl(d);
  };
  // a pasted project URL on another forge moves the address there
  const pastePath = (v: string) => {
    setPath(v);
    const at = parseUrl(v);
    if (!at || at.host === hostOf(url)) return;
    setUrl(at.origin);
    // a token typed for the other address is not sent to this one
    setToken("");
    // a public instance says which forge it runs
    const known = sources.data?.find((s) => hostOf(s.default_url) === at.host);
    if (known) setSource(known.id);
  };

  const next = async (e: FormEvent) => {
    e.preventDefault();
    setBusy(true);
    setError(null);
    try {
      if (mode === "one") setFound(await api.post<S["SourceProject"]>("/imports/lookup", { ...conn, path }));
      else setConnected(await api.post<S["Connected"]>("/imports/connect", conn));
      window.scrollTo(0, 0);
    } catch (err) {
      setError(err);
    } finally {
      setBusy(false);
    }
  };
  const back = () => {
    setFound(null);
    setConnected(null);
    window.scrollTo(0, 0);
  };
  const started = (id: number) => {
    nav(`/import/${id}`);
    window.scrollTo(0, 0);
  };

  return (
    <div className="page stack list-page import-page">
      <ListHead title={t("title")} sub={t("sub")} />
      <Steps names={stepNames(t)} at={found || connected ? 1 : 0} />
      {found ? (
        <ImportOne conn={conn} project={found} back={back} started={started} />
      ) : connected ? (
        <ImportMany conn={conn} connected={connected} back={back} started={started} />
      ) : (
        <form className="import-card stack" onSubmit={next}>
          <ErrorBox error={error} />
          <FieldGroup label={t("form.from")}>
            <Choices
              label={t("step.source")}
              value={source}
              onChange={pickSource}
              options={(sources.data ?? []).map((s) => ({
                value: s.id,
                label: s.name,
                hint: s.id === "github" ? t("form.enterprise", { version: s.minimum_version }) : `${s.minimum_version}+`,
              }))}
            />
          </FieldGroup>
          <div className="grid2">
            <Field label={t("form.address")} hint={info ? t("form.address_hint", { host: hostOf(info.default_url), name: info.name }) : t("form.address_hint_any", { host: "" })}>
              <input inputMode="url" {...AS_TYPED} value={url} onChange={(e) => setUrl(e.target.value)} placeholder={info?.default_url} />
            </Field>
            <Field
              label={t("form.token")}
              hint={t(source === "github" ? "form.token_hint_github" : "form.token_hint", { scopes: info?.token_scopes ?? t("form.read_access") })}
            >
              <PasswordInput autoComplete="off" value={token} onChange={(e) => setToken(e.target.value)} />
            </Field>
          </div>
          <div className="grid2">
            <FieldGroup label={t("form.import")}>
              <Segmented
                label={t("form.what")}
                value={mode}
                onChange={setMode}
                options={[
                  { value: "one", label: t("form.one") },
                  { value: "many", label: t("form.many") },
                ]}
              />
            </FieldGroup>
            {mode === "one" && (
              <Field label={t("form.project")} hint={t("form.project_hint")}>
                <ProjectField conn={conn} value={path} onChange={pastePath} placeholder={source === "gitlab" ? "group/project" : "owner/repository"} />
              </Field>
            )}
          </div>
          <p className="small muted" style={{ margin: 0 }}>
            <Lock size={12} />{" "}
            {t(source === "gitlab" ? "form.people_gitlab" : "form.people_token")}
          </p>
          <div className="form-actions">
            <button className="btn primary" aria-busy={busy} disabled={busy || !url.trim() || (mode === "one" && !path.trim())}>
              {busy ? <Loader2 size={15} className="spin" /> : null} {t(mode === "one" ? "form.find" : "form.connect")}
            </button>
          </div>
        </form>
      )}
      <ImportHistory />
    </div>
  );
}

/** What the source suggests for `path` (`owner/`, `owner/name` or words), kept: an owner's projects are
 * asked for once. An answer with none (its limit, it refused) is soon asked for again. */
const useSuggested = (conn: Conn, path: string, wanted: boolean) =>
  useQuery({
    queryKey: ["import-suggest", conn.source, conn.url, conn.token, path],
    queryFn: () => api.post<S["Suggestions"]>("/imports/suggest", { ...conn, path }),
    enabled: wanted,
    retry: false,
    staleTime: (q) => (q.state.data?.projects.length ? 300_000 : 10_000),
    // more of the same name: what the last one found stays until the next comes
    placeholderData: (last, q) => (String(q?.queryKey.at(-1)).includes("/") === path.includes("/") ? last : undefined),
  });

/**
 * A project of the source, suggested as one types: its owner's once `owner/` is there, narrowed here;
 * without one, the token's own, else by words. It fills the field, it does not gate it: nothing is
 * said while the source is asked, nor when it refuses, and an address is taken as it is.
 */
function ProjectField({ conn, value, onChange, placeholder, label }: { conn: Conn; value: string; onChange: (v: string) => void; placeholder: string; label?: string }) {
  // asked for while the field is in use: never at each letter of the token, nor of the address
  const [here, setHere] = useState(false);
  const typed = value.trim().replace(/^\/+/, "").toLowerCase();
  const at = typed.lastIndexOf("/") + 1;
  const asked = here && parseUrl(value) === null;
  // the owner stands once its slash is typed, whatever is typed after it
  const owner = useDebounced(typed.slice(0, at), 200);
  const text = useDebounced(typed, 250);
  const theirs = useSuggested(conn, owner, asked && (owner !== "" || !!conn.token));
  const like = (p: S["SuggestedProject"]) => {
    const path = p.full_path.toLowerCase();
    return path.startsWith(typed.slice(0, at)) && typed.slice(at).split(/\s+/).every((word) => path.includes(word, at));
  };
  const known = (theirs.data?.projects ?? []).filter(like);
  // by its name: an owner's when they have more than was listed; without one, when the token has none like it
  const settled = theirs.isFetched && !theirs.isPlaceholderData;
  const wanted = text.includes("/") ? text !== owner && settled && !!theirs.data?.more : text !== "" && (!conn.token || (settled && known.length === 0));
  const named = useSuggested(conn, text, asked && wanted);
  const found = (named.data?.projects ?? []).filter((p) => at === 0 || like(p));
  const rank = (p: S["SuggestedProject"]) => (p.full_path.toLowerCase() === typed ? 0 : p.full_path.toLowerCase().startsWith(typed) ? 1 : 2);
  const seen = new Set<string>();
  const items = (asked && (typed || conn.token) ? [...known, ...found] : [])
    .filter((p) => !seen.has(p.full_path) && !!seen.add(p.full_path))
    .sort((a, b) => rank(a) - rank(b))
    .slice(0, 10);
  return (
    <span className="import-find" onFocus={() => setHere(true)} onBlur={() => setHere(false)}>
      <Suggest
        value={value}
        onChange={onChange}
        // typed whole, there is nothing left to suggest: Enter sends
        items={items.length === 1 && rank(items[0]) === 0 ? [] : items}
        itemValue={(p) => p.full_path}
        placeholder={placeholder}
        label={label}
        render={(p) => (
          <>
            <span className="select-text">
              <span>{p.full_path}</span>
              {p.description && <span className="select-hint">{p.description}</span>}
            </span>
            {p.visibility !== "public" && <Visibility v={p.visibility} />}
          </>
        )}
      />
    </span>
  );
}

/** Where projects land: the user's namespace and their groups (the first
 * until one is picked), as select options, and the path of the one picked. */
function useTarget(personalFirst: boolean) {
  const { t } = useTranslation("import");
  const { user } = useSession();
  const groups = useGroups();
  const [picked, setTarget] = useState("");
  const personal = user?.namespace_id ? [{ value: String(user.namespace_id), label: t("personal", { name: user.username }), path: user.username }] : [];
  const list = (groups.data ?? []).map((g) => ({ value: String(g.id), label: g.full_path, path: g.full_path }));
  const options = personalFirst ? [...personal, ...list] : [...list, ...personal];
  const targetId = picked || (options[0]?.value ?? "");
  return { options, targetId, setTarget, path: options.find((o) => o.value === targetId)?.path ?? "" };
}

function ConnectedBar({ conn, who, version, back }: { conn: Conn; who?: string; version?: string | null; back: () => void }) {
  const { t } = useTranslation("import");
  const sourceName = useSourceName();
  return (
    <div className="import-connected">
      <CheckCircle2 size={16} className="ic-ok" />
      <span>
        <Trans
          t={t}
          i18nKey={who ? "bar.as" : conn.token ? "bar.token" : "bar.public"}
          values={{ source: sourceName(conn.source) }}
          components={{ host: <strong>{hostOf(conn.url)}</strong>, who: <strong>@{who}</strong> }}
        />
        {version && <span className="muted"> · {version}</span>}
      </span>
      <span className="grow" />
      <button className="link-btn small" onClick={back}>
        {t("bar.change")}
      </button>
    </div>
  );
}

function BringAlong({ options, setOptions }: { options: S["Options"]; setOptions: (o: S["Options"]) => void }) {
  const { t } = useTranslation("import");
  return (
    <Section title={t("along.title")} description={t("along.about")}>
      <div className="import-options">
        {OPTIONS.map(([k, hint]) => (
          <label className="check top" key={k}>
            <input type="checkbox" checked={options[k] ?? false} onChange={(e) => setOptions({ ...options, [k]: e.target.checked })} />
            <span>
              {t(`what.${k}`)} {hint && <span className="faint small">· {t(`what_hint.${hint}`)}</span>}
            </span>
          </label>
        ))}
      </div>
    </Section>
  );
}

/** Start the import (its dry run), with what was chosen. */
function usePlan(conn: Conn, started: (id: number) => void) {
  const qc = useQueryClient();
  const [error, setError] = useState<unknown>(null);
  const [busy, setBusy] = useState(false);
  const plan = async (target: string, options: S["Options"], projects: S["ImportProjectBody"][]) => {
    setBusy(true);
    setError(null);
    try {
      const d = await api.post<S["ImportDetail"]>("/imports", { ...conn, target_namespace_id: Number(target), options, projects });
      // its page has it already: the steps stay in place
      qc.setQueryData(["import", String(d.id)], d);
      started(d.id);
    } catch (err) {
      setError(err);
    } finally {
      setBusy(false);
    }
  };
  return { plan, error, busy };
}

function PlanButton({ busy, disabled, back, onClick }: { busy: boolean; disabled: boolean; back: () => void; onClick: () => void }) {
  const { t } = useTranslation("import");
  return (
    <>
      <div className="form-actions">
        <button className="btn" onClick={back}>
          {t("back")}
        </button>
        <button className="btn primary" aria-busy={busy} disabled={busy || disabled} onClick={onClick}>
          {busy ? <Loader2 size={15} className="spin" /> : null} {t("plan")}
        </button>
      </div>
      <p className="small muted" style={{ margin: 0, textAlign: "right" }}>
        {t("plan_note")}
      </p>
    </>
  );
}

/** The path a project gets here, under the group it lands in, to change. */
function TargetPath({ target, source, value, onChange, disabled }: { target: string; source: string; value: string; onChange: (v: string) => void; disabled?: boolean }) {
  const { t } = useTranslation("import");
  return (
    <span className="import-target" onClick={(e) => e.preventDefault()}>
      <span className="import-under">
        <ArrowRight size={13} className="faint" /> <span className="faint mono small">{target}/</span>
      </span>
      <input className="mono" aria-label={t("path_for", { name: source })} {...AS_TYPED} value={value} onChange={(e) => onChange(e.target.value)} disabled={disabled} />
    </span>
  );
}

function ProjectLine({ p }: { p: S["SourceProject"] }) {
  const { t } = useTranslation("import");
  return (
    <div className="grow" style={{ minWidth: 0 }}>
      <div className="row-title wrap">
        <span className="import-name">{p.full_path}</span>
        <VisibilityBadge v={p.visibility} />
        {p.archived && (
          <StateBadge tone="neutral" icon={Archive}>
            {t("archived")}
          </StateBadge>
        )}
        {/* // not words: an algorithm */}
        {p.object_format === "sha256" && <span className="pill">SHA-256</span>}
        {p.empty && <span className="pill">{t("empty")}</span>}
      </div>
      {p.description && <div className="row-desc ellipsis">{p.description}</div>}
    </div>
  );
}

function ImportOne({ conn, project, back, started }: { conn: Conn; project: S["SourceProject"]; back: () => void; started: (id: number) => void }) {
  const { t } = useTranslation("import");
  const { options: targets, targetId, setTarget } = useTarget(true);
  const [path, setPath] = useState(project.path);
  const [options, setOptions] = useState<S["Options"]>(ALL_OPTIONS);
  const { plan, error, busy } = usePlan(conn, started);
  return (
    <div className="stack">
      <ConnectedBar conn={conn} back={back} />
      <ErrorBox error={error} />
      <Section title={t("form.project")} description={t("project.about")}>
        <div className="list rows">
          <a className="item import-row" href={project.web_url} target="_blank" rel="noreferrer">
            <ProjectLine p={project} />
            <ExternalLink size={14} className="faint" />
          </a>
        </div>
      </Section>
      <Section title={t("into.title")} description={t("into.one")}>
        <div className="row wrap">
          <Select label={t("into.namespace")} value={targetId} onChange={setTarget} options={targets} style={{ flex: "1 1 200px", maxWidth: 320 }} />
          <span className="faint">/</span>
          <input className="mono import-path" aria-label={t("into.path")} {...AS_TYPED} value={path} onChange={(e) => setPath(e.target.value)} />
        </div>
      </Section>
      <BringAlong options={options} setOptions={setOptions} />
      <PlanButton
        busy={busy}
        back={back}
        disabled={!targetId || !path.trim()}
        onClick={() => plan(targetId, options, [{ source_id: project.id, source_path: project.full_path, target_path: path.trim() }])}
      />
    </div>
  );
}

function ImportMany({ conn, connected, back, started }: { conn: Conn; connected: S["Connected"]; back: () => void; started: (id: number) => void }) {
  const { t } = useTranslation("import");
  const { options: targets, targetId, setTarget, path: target } = useTarget(false);
  // "" lists every project the token reads; "?" is a name typed by hand
  const signedIn = !!connected.username;
  const [owner, setOwner] = useState(signedIn ? (connected.namespaces[0]?.path ?? "") : "?");
  // a name typed by hand is listed once it is entered, not at each keystroke
  const [typed, setTyped] = useState("");
  const [entered, setEntered] = useState("");
  const from = owner === "?" ? entered : owner;
  const listing = useQuery({
    queryKey: ["import-projects", conn.source, conn.url, from],
    queryFn: () => api.post<S["SourceProject"][]>("/imports/projects", { ...conn, owner: from }),
    enabled: owner !== "?" || from !== "",
    staleTime: 60_000,
    retry: false,
  });
  const [added, setAdded] = useState<S["SourceProject"][]>([]);
  const projects = useMemo(() => {
    const seen = new Set<string>();
    return [...(listing.data ?? []), ...added].filter((p) => !seen.has(p.id) && !!seen.add(p.id));
  }, [listing.data, added]);
  // archived projects start unpicked; a new listing picks its own
  const [picked, setPicked] = useState<Set<string>>(new Set());
  const [pickedFor, setPickedFor] = useState<unknown>(null);
  if (listing.data && pickedFor !== listing.data) {
    setPickedFor(listing.data);
    setPicked(new Set([...listing.data.filter((p) => !p.archived).map((p) => p.id), ...added.map((p) => p.id)]));
  }
  const prefix = from.replace(/^\/+|\/+$/g, "");
  const relative = (p: S["SourceProject"]) => (prefix && p.full_path.toLowerCase().startsWith(prefix.toLowerCase() + "/") ? p.full_path.slice(prefix.length + 1) : p.path);
  const [paths, setPaths] = useState<Record<string, string>>({});
  const [filter, setFilter] = useState("");
  const [adding, setAdding] = useState("");
  const [addError, setAddError] = useState<unknown>(null);
  const add = async (e: FormEvent) => {
    e.preventDefault();
    setAddError(null);
    try {
      const p = await api.post<S["SourceProject"]>("/imports/lookup", { ...conn, path: adding });
      setAdded([...added, p]);
      setPicked(new Set([...picked, p.id]));
      setAdding("");
    } catch (err) {
      setAddError(err);
    }
  };
  const [options, setOptions] = useState<S["Options"]>(ALL_OPTIONS);
  const { plan, error, busy } = usePlan(conn, started);
  const list = projects.filter((p) => p.full_path.toLowerCase().includes(filter.toLowerCase()));
  const all = list.length > 0 && list.every((p) => picked.has(p.id));
  const toggle = (id: string) => {
    const next = new Set(picked);
    if (next.has(id)) next.delete(id);
    else next.add(id);
    setPicked(next);
  };
  const owners = [
    ...connected.namespaces.map((n) => ({ value: n.path, label: n.kind === "user" ? t("pick.your_projects", { path: n.path }) : n.path, hint: n.name !== n.path ? n.name : undefined })),
    ...(signedIn ? [{ value: "", label: t("pick.everything") }] : []),
    { value: "?", label: t("pick.other") },
  ];
  const inGroups = conn.source === "gitlab";
  return (
    <div className="stack">
      <ConnectedBar conn={conn} who={connected.username} version={connected.version} back={back} />
      <ErrorBox error={error} />
      <Section title={t("form.from")} description={t(inGroups ? "pick.about_groups" : "pick.about_organizations")}>
        <div className="row wrap">
          <Select label={t("pick.from")} value={owner} onChange={setOwner} options={owners} style={{ maxWidth: 360 }} />
          {owner === "?" && (
            <input
              {...AS_TYPED}
              value={typed}
              onChange={(e) => setTyped(e.target.value)}
              onBlur={() => setEntered(typed.trim())}
              onKeyDown={(e) => {
                if (e.key === "Enter" && !composing(e)) setEntered(typed.trim());
              }}
              placeholder={t(inGroups ? "pick.group_example" : "pick.organization_example")}
              aria-label={t(inGroups ? "pick.group" : "pick.organization")}
              style={{ maxWidth: 280 }}
            />
          )}
        </div>
      </Section>
      <Section title={t("into.title")} description={t("into.many")}>
        <Select label={t("into.group")} value={targetId} onChange={setTarget} options={targets} style={{ maxWidth: 360 }} />
      </Section>
      <Section
        title={t("step.projects")}
        description={t("pick.about", { picked: picked.size, total: projects.length })}
      >
        <div className="stack import-choose">
        <ErrorBox error={listing.error} />
        <form className="inline-form" onSubmit={add}>
          <ProjectField conn={conn} value={adding} onChange={setAdding} placeholder={t(inGroups ? "pick.add_group_example" : "pick.add_owner_example")} label={t("pick.add_label")} />
          <button className="btn" disabled={!adding.trim()}>
            <Plus size={14} /> {t("pick.add")}
          </button>
        </form>
        <ErrorBox error={addError} />
        {listing.isFetching ? (
          <Empty>
            <Loader2 size={15} className="spin" /> {t("pick.listing")}
          </Empty>
        ) : projects.length === 0 ? (
          <Empty>{from ? t("pick.none_under", { name: from }) : owner === "" ? t("pick.none") : t(inGroups ? "pick.name_group" : "pick.name_organization")}</Empty>
        ) : (
          <>
            <div className="row wrap">
              <SearchField value={filter} onChange={setFilter} placeholder={t("pick.filter")} />
              <span className="grow" />
              <button
                className="btn small"
                onClick={() => {
                  const next = new Set(picked);
                  for (const p of list) all ? next.delete(p.id) : next.add(p.id);
                  setPicked(next);
                }}
              >
                {t(all ? "pick.no_one" : "pick.all")}
              </button>
            </div>
            <div className="list rows import-pick">
              {list.map((p) => (
                <label className="item" key={p.id}>
                  <span className="import-lead">
                    <input type="checkbox" checked={picked.has(p.id)} onChange={() => toggle(p.id)} />
                  </span>
                  <ProjectLine p={p} />
                  {picked.has(p.id) && <TargetPath target={target} source={p.full_path} value={paths[p.id] ?? relative(p)} onChange={(v) => setPaths({ ...paths, [p.id]: v })} />}
                </label>
              ))}
            </div>
          </>
        )}
        </div>
      </Section>
      <BringAlong options={options} setOptions={setOptions} />
      <PlanButton
        busy={busy}
        back={back}
        disabled={picked.size === 0 || !targetId}
        onClick={() =>
          plan(
            targetId,
            options,
            projects.filter((p) => picked.has(p.id)).map((p) => ({ source_id: p.id, source_path: p.full_path, target_path: paths[p.id] ?? relative(p) })),
          )
        }
      />
    </div>
  );
}

function ImportHistory() {
  const { t } = useTranslation("import");
  const sourceName = useSourceName();
  const q = useQuery({ queryKey: ["imports"], queryFn: () => api.get<S["Import"][]>("/imports") });
  if (!q.data?.length) return null;
  return (
    <section className="stack" style={{ gap: 10, marginTop: 12 }}>
      <h2 className="section-title">{t("previous")}</h2>
      <div className="list rows">
        {q.data.map((i) => (
          <Link className="item import-row" key={i.id} to={`/import/${i.id}`}>
            <StatusIcon status={i.status} />
            <div className="grow" style={{ minWidth: 0 }}>
              <div className="row-title">
                {sourceName(i.source)} · {hostOf(i.base_url)}
                <ArrowRight size={13} className="faint" />
                {i.target_path}
              </div>
              <div className="row-meta">
                <span>#{i.id}</span>
                <span>{statusText(t, i.status)}</span>
              </div>
            </div>
            <span className="row-time">{ago(i.created_at)}</span>
          </Link>
        ))}
      </div>
    </section>
  );
}

function StatusIcon({ status, size = 16 }: { status: string; size?: number }) {
  const { t } = useTranslation("import");
  const label = t(`icon.${status as "running"}`, { defaultValue: status });
  if (status === "finished" || status === "planned") return <CheckCircle2 size={size} className="ic-ok" aria-label={label} />;
  if (status === "failed") return <CircleX size={size} className="ic-danger" aria-label={label} />;
  // as in CI: an empty square would read as a box to tick, after the review's
  if (status === "canceled") return <CircleSlash size={size} className="faint" aria-label={label} />;
  if (status === "skipped") return <ChevronsRight size={size} className="faint" aria-label={label} />;
  if (status === "pending") return <CircleDashed size={size} className="faint" aria-label={label} />;
  return <Loader2 size={size} className="spin ic-info" aria-label={label} />;
}

/** What a project's import is at: the parts have the options' names. */
function stageText(t: Words, stage?: string | null) {
  if (!stage) return t("stage.starting");
  if (stage === "project" || stage === "repository" || stage === "cleanup") return t(`stage.${stage}`);
  return t(`what.${stage as "issues"}`, { defaultValue: stage });
}

export function ImportDetailPage() {
  const { t } = useTranslation(["import", "common"]);
  const sourceName = useSourceName();
  const { id } = useParams();
  const qc = useQueryClient();
  const confirm = useConfirm();
  const q = useQuery({
    queryKey: ["import", id],
    queryFn: () => api.get<S["ImportDetail"]>(`/imports/${id}`),
    refetchInterval: (query) => (query.state.data && ACTIVE.includes(query.state.data.status) ? 2000 : false),
  });
  const [skip, setSkip] = useState<Set<number>>(new Set());
  const [paths, setPaths] = useState<Record<string, string>>({});
  const [token, setToken] = useState("");
  const refresh = () => {
    qc.invalidateQueries({ queryKey: ["import", id] });
    qc.invalidateQueries({ queryKey: ["imports"] });
  };
  const run = useAct(refresh);
  const send = (path: string, body: object, done: string) => run(() => api.post(`/imports/${id}/${path}`, body), done);
  return (
    <div className="page stack list-page import-page">
      <Q q={q}>
        {(d) => {
          const planned = d.status === "planned";
          const active = ACTIVE.includes(d.status);
          const failed = d.projects.filter((p) => p.status === "failed").length;
          return (
            <>
              <ListHead
                title={t("title")}
                sub={
                  <>
                    {sourceName(d.source)} · {hostOf(d.base_url)} <ArrowRight size={13} /> <Link to={`/${d.target_path}`}>{d.target_path}</Link>
                    {"\u00a0· "}
                    {t("started", { when: ago(d.created_at) })}
                  </>
                }
              />
              {/* canceled, it has no next step; done, but for a project that failed */}
              {d.status !== "canceled" && <Steps names={stepNames(t)} at={planned || d.status === "planning" ? 2 : d.status === "finished" && !failed ? 4 : 3} />}
              <div className={`import-status ${d.status}`}>
                <StatusIcon status={d.status} />
                <strong>{statusText(t, d.status)}</strong>
                <ImportCounts d={d} />
              </div>
              {failed > 0 && !planned && !active && (
                <form
                  className="import-retry"
                  onSubmit={(e) => {
                    e.preventDefault();
                    send("retry", { token: token || undefined, paths }, t("retry.done"));
                    setToken("");
                  }}
                >
                  <AlertTriangle size={16} className="ic-warn" />
                  <span className="grow">
                    {t("retry.failed", { count: failed })}
                  </span>
                  {!d.has_token && (
                    <PasswordInput placeholder={t("retry.token_again")} aria-label={t("retry.token")} value={token} onChange={(e) => setToken(e.target.value)} />
                  )}
                  <button className="btn small">
                    <RotateCcw size={13} /> {t("retry.submit")}
                  </button>
                </form>
              )}
              <div className="list rows import-projects">
                {d.projects.map((p) => (
                  <ImportRow
                    key={p.id}
                    p={p}
                    target={d.target_path}
                    planned={planned}
                    editable={planned || (p.status === "failed" && !p.project_id && !active)}
                    skipped={skip.has(p.id)}
                    toggle={() => {
                      const next = new Set(skip);
                      next.has(p.id) ? next.delete(p.id) : next.add(p.id);
                      setSkip(next);
                    }}
                    path={paths[p.id] ?? p.target_path}
                    setPath={(v) => setPaths({ ...paths, [p.id]: v })}
                  />
                ))}
              </div>
              {(planned || active) && (
                <div className="form-actions">
                  <button
                    className="btn"
                    onClick={async () => {
                      const body = t(d.status === "running" ? "stop.running" : "stop.planned");
                      if (await confirm({ title: t("stop.title"), body, action: t("stop.submit"), danger: true })) send("cancel", {}, t("stop.done"));
                    }}
                  >
                    {d.status === "running" ? t("stop.submit") : t("common:actions.cancel")}
                  </button>
                  {planned && (
                    <button className="btn primary" disabled={d.projects.every((p) => skip.has(p.id))} onClick={() => send("start", { skip: [...skip], paths }, t("start_done"))}>
                      <Download size={15} /> {t("start")}
                    </button>
                  )}
                </div>
              )}
              {/* last: they come one after the other while it runs, and move nothing */}
              <ImportPeople d={d} active={active} />
            </>
          );
        }}
      </Q>
    </div>
  );
}

function ImportCounts({ d }: { d: S["ImportDetail"] }) {
  const { t } = useTranslation("import");
  const counts = useMemo(() => {
    const m = new Map<string, number>();
    for (const p of d.projects) m.set(p.status, (m.get(p.status) ?? 0) + 1);
    return m;
  }, [d.projects]);
  const parts = (["finished", "running", "pending", "planned", "failed", "skipped", "canceled"] as const).filter((s) => counts.get(s));
  return (
    <span className="muted small">
      {t("count.projects", { count: d.projects.length })}
      {parts.map((s) => ` · ${t(`count.${s}`, { count: counts.get(s) })}`)}
    </span>
  );
}

/** People of the source with an account here, or the others: asked for only once wanted, and again when their count changes. */
const useImportUsers = (id: number, matched: boolean, count: number, wanted: boolean) =>
  useQuery({ queryKey: ["import-users", id, matched, count], queryFn: () => api.get<S["ImportUser"][]>(`/imports/${id}/users?matched=${matched}`), enabled: wanted });

/** Who the import met on the source: those with an account here, and how many others (a big project has
 * hundreds), their names once asked for. While it runs, the counts alone. */
function ImportPeople({ d, active }: { d: S["ImportDetail"]; active: boolean }) {
  const { t } = useTranslation("import");
  const sourceName = useSourceName();
  const { matched, unmatched, unmatched_with_email } = d.people;
  const [all, setAll] = useState(false);
  const [named, setNamed] = useState(false);
  const accounts = useImportUsers(d.id, true, matched, all && !active);
  const others = useImportUsers(d.id, false, unmatched, named && !active);
  if (!matched && !unmatched) return null;
  const users = accounts.data ?? d.users;
  const names = named ? others.data : undefined;
  return (
    <section className="stack import-people">
      <h2 className="section-title">{t("people.heading")}</h2>
      {matched > 0 && <p>{t("people.matched", { count: matched })}</p>}
      {matched > 0 && !active && (
        <div className="import-users">
          {users.map((u) => (
            <span key={u.source_user_id} className="import-user" title={u.email ?? undefined}>
              @{u.username} <ArrowRight size={11} /> @{u.local_username}
            </span>
          ))}
          {!all && matched > users.length && (
            <button type="button" className="link-btn small" onClick={() => setAll(true)}>
              {t("people.more", { count: matched - users.length })}
            </button>
          )}
        </div>
      )}
      {unmatched > 0 && (
        <p>
          {t("people.unmatched", { count: unmatched })} {unmatched_with_email > 0 && t("people.theirs", { count: unmatched, source: sourceName(d.source) })}
        </p>
      )}
      {unmatched > 0 && !active && (
        <button type="button" className="link-btn small import-fold" aria-expanded={!!names} aria-busy={others.isFetching} onClick={() => setNamed(!named)}>
          {names ? <ChevronUp size={14} aria-hidden /> : <ChevronDown size={14} aria-hidden />}
          {t(names ? "people.hide" : "people.names")}
        </button>
      )}
      <ErrorBox error={accounts.error ?? others.error} />
      {names && (
        <p className="import-names">
          {names.map((u) => `@${u.username}`).join(", ")}
          {unmatched > names.length && ` ${t("people.and_more", { count: unmatched - names.length })}`}
        </p>
      )}
    </section>
  );
}

type Counts = { done: number; total: number };

function ImportRow({
  p,
  target,
  planned,
  editable,
  skipped,
  toggle,
  path,
  setPath,
}: {
  p: S["ImportProject"];
  target: string;
  planned: boolean;
  editable: boolean;
  skipped: boolean;
  toggle: () => void;
  path: string;
  setPath: (v: string) => void;
}) {
  const { t } = useTranslation("import");
  const r = p.report as unknown as S["Report"];
  const progress = p.progress as unknown as Record<string, Counts>;
  const [open, setOpen] = useState(false);
  const warnings = r.warnings ?? [];
  const facts = ["merge_requests", "issues", "labels", "variables", "members"] as const;
  return (
    <div className={`item import-project ${skipped ? "skipped" : ""}`}>
      <span className="import-lead">
        {planned ? <input type="checkbox" checked={!skipped} onChange={toggle} aria-label={t("row.pick", { name: p.source_path })} /> : <StatusIcon status={p.status} />}
      </span>
      <div className="grow stack" style={{ gap: 6, minWidth: 0 }}>
        <div className="row-title wrap">
          <span className="import-name">{p.source_path}</span>
          {editable ? (
            <TargetPath target={target} source={p.source_path} value={path} onChange={setPath} disabled={skipped} />
          ) : (
            <span className="import-under">
              <ArrowRight size={13} className="faint" />
              {p.project_id && p.status === "finished" ? (
                <Link to={`/${target}/${p.target_path}`} className="mono">
                  {target}/{p.target_path}
                </Link>
              ) : (
                <span className="mono faint">
                  {target}/{p.target_path}
                </span>
              )}
            </span>
          )}
          {/* // not words: an algorithm */}
          {r.object_format === "sha256" && <span className="pill">SHA-256</span>}
        </div>
        <div className="row-meta">
          {facts
            .filter((k) => r[k] != null)
            .map((k) => (
              <span key={k}>{t(`row.${k}`, { count: r[k]! })}</span>
            ))}
          {r.repository_bytes != null && <span>{t("row.repository", { size: sizeOf(r.repository_bytes) })}</span>}
          {r.lfs_bytes != null && <span>{t("row.lfs", { size: sizeOf(r.lfs_bytes) })}</span>}
        </div>
        {p.status === "running" && (
          <div className="import-progress">
            <span>{stageText(t, p.stage)}</span>
            {Object.entries(progress).map(([k, c]) => (
              <span key={k} className="import-bar" title={t(`bar_progress.${k as "issues"}`, { done: c.done, total: c.total, defaultValue: k })}>
                <span style={{ width: `${c.total ? (100 * c.done) / c.total : 100}%` }} />
              </span>
            ))}
          </div>
        )}
        {p.error && <div className={`small ${p.status === "failed" ? "error-text" : "muted"}`}>{p.error}</div>}
        {warnings.length > 0 && (
          <div className="import-warnings">
            <button className="link-btn small" onClick={() => setOpen(!open)} aria-expanded={open}>
              <AlertTriangle size={13} className="ic-warn" /> {t("row.warnings", { count: warnings.length })}
            </button>
            {open && (
              <ul>
                {warnings.map((w, i) => (
                  <li key={i}>{w}</li>
                ))}
              </ul>
            )}
          </div>
        )}
      </div>
      {p.project_id && p.status === "finished" && (
        <Link className="icon-btn" to={`/${target}/${p.target_path}`} aria-label={t("row.open")} title={t("row.open")}>
          <ExternalLink size={15} />
        </Link>
      )}
    </div>
  );
}
