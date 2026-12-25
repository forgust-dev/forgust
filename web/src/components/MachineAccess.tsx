// What lets a server, a script or another service in: one list and one form over deploy tokens,
// deploy keys and access tokens. The form asks what the machine does; the credential follows.
import { useEffect, useState, type FormEvent, type ReactNode } from "react";
import { Link, useSearchParams } from "react-router-dom";
import { useMutation, useQuery, useQueryClient } from "../api/query";
import { Trans, useTranslation } from "react-i18next";
import { Ban, Bot, Braces, Clock, Code2, Container, Hourglass, SlidersHorizontal, type LucideIcon } from "lucide-react";
import { api, LEVELS, type S } from "../api/client";
import { ago, day, moment, slug, until } from "../words";
import { PURPOSES, type Purpose } from "../machineAccessLink";
import { useConfirm } from "../shell/dialog";
import { Segmented, Choices, Select, Switch } from "./controls";
import { DateField } from "./DateField";
import { FormActions, FormDialog, useJustAdded } from "./FormDialog";
import { EmptyRow, ListSection } from "./settings";
import { ScopePicker } from "./Tokens";
import { AS_TYPED, Badge, Commands, ErrorBox, Field, FieldGroup, LevelSelect, NewSecret, Q, StateBadge, levelMark } from "./ui";

/** Where access is given: a project, or a group (every project in it). */
export type Place = {
  /** its API address: `/projects/12`, `/groups/3` */
  base: string;
  /** what a machine clones; a group's holds PROJECT, to replace */
  httpUrl: string;
  /** none for a group: a deploy key is a project's */
  sshUrl?: string;
  /** none while the registry is off */
  registry?: S["RegistryAddress"] | null;
  /** where the API answers about it */
  apiUrl: string;
  /** bots can be members of it (not of a person's own namespace) */
  bots: boolean;
  /** where CI jobs of other projects are let in */
  jobTokens?: string;
};

type Row = {
  id: number;
  key: string;
  kind: "deploy_key" | "deploy_token" | "access_token";
  name: string;
  does: Does[];
  role?: string;
  /** how it is told apart: a fingerprint, a username */
  mark: string;
  created: string;
  expires?: string | null;
  used?: string | null;
  /** its uses were not counted from its first day */
  uncounted: boolean;
  previous?: string | null;
  live: boolean;
  revoked: boolean;
};
type Does = "pull_code" | "push_code" | "pull_images" | "push_images" | "read_api" | "api" | "mcp";

/** What each is about: the code, the images and the assistants by the menu's icons (Code, Container
 *  registry, AI assistants), then the API and the rest. */
const ABOUT: Record<Does | "other", LucideIcon> = {
  pull_code: Code2,
  push_code: Code2,
  pull_images: Container,
  push_images: Container,
  read_api: Braces,
  api: Braces,
  mcp: Bot,
  other: SlidersHorizontal,
};
const About = ({ what, size }: { what: Does | "other"; size: number }) => {
  const Icon = ABOUT[what];
  return <Icon size={size} aria-hidden />;
};

/** What a token's scopes let it do, as the server reads them (`project_role` in auth/authz.rs,
 *  `actions_for` in registry.rs): an access token's code scopes open the images too. */
function doesOf(scopes: string[], bot: boolean): Does[] {
  const has = (...any: string[]) => any.some((x) => scopes.includes(x));
  const all = bot && has("api");
  const reads = bot && has("read_api", "read_repository", "mcp");
  const out: Does[] = [];
  if (all) out.push("api");
  else if (has("read_api")) out.push("read_api");
  if (all || has("write_repository")) out.push("push_code");
  else if (reads || has("read_repository")) out.push("pull_code");
  if (all || has("write_registry") || (bot && has("write_repository"))) out.push("push_images");
  else if (reads || has("read_registry")) out.push("pull_images");
  if (has("mcp")) out.push("mcp");
  return out;
}

const DAY = 86_400_000;
const SOON = 14 * DAY;
const LONG = 90 * DAY;

function useAccesses(place: Place) {
  const key = ["machine-access", place.base];
  return {
    key,
    list: useQuery({
      queryKey: key,
      queryFn: async (): Promise<Row[]> => {
        const [keys, deploys, bots] = await Promise.all([
          place.sshUrl ? api.get<S["DeployKey"][]>(`${place.base}/deploy_keys`) : [],
          api.get<S["DeployToken"][]>(`${place.base}/deploy_tokens`),
          place.bots ? api.get<S["AccessTokenDto"][]>(`${place.base}/access_tokens`) : [],
        ]);
        type Dated = { created_at: string; expires_at?: string | null; last_used_at?: string | null };
        const dates = (k: Dated) => ({ created: k.created_at, expires: k.expires_at, used: k.last_used_at });
        const token = (k: S["DeployToken"] | S["AccessTokenDto"]) => ({ ...dates(k), name: k.name, previous: k.previous_expires_at, live: !k.expired && !k.revoked, revoked: k.revoked });
        const rows: Row[] = [
          ...keys.map((k): Row => ({ ...dates(k), id: k.id, key: `deploy_key${k.id}`, kind: "deploy_key", name: k.title, does: [k.can_push ? "push_code" : "pull_code"], mark: k.fingerprint, uncounted: true, live: !k.expired, revoked: false })),
          ...deploys.map((k): Row => ({ ...token(k), id: k.id, key: `deploy_token${k.id}`, kind: "deploy_token", does: doesOf(k.scopes, false), mark: k.username, uncounted: !k.token_prefix })),
          ...bots.map((k): Row => ({ ...token(k), id: k.bot_user_id, key: `@${k.bot_username}`, kind: "access_token", does: doesOf(k.scopes, true), role: k.access_level, mark: `@${k.bot_username}`, uncounted: false })),
        ];
        return rows.sort((a, b) => Date.parse(b.created) - Date.parse(a.created));
      },
    }),
  };
}

const API: Record<Row["kind"], string> = { deploy_key: "deploy_keys", deploy_token: "deploy_tokens", access_token: "access_tokens" };

/** What was made: its secret, and what it does, for the commands. */
type Handed = { key: string; does: Does[]; name: string; token?: string; username?: string | null; note?: string };

export function MachineAccess({ place, description }: { place: Place; description: string }) {
  const { t } = useTranslation("settings");
  const qc = useQueryClient();
  const confirm = useConfirm();
  const { key, list } = useAccesses(place);
  const [params, setParams] = useSearchParams();
  const [adding, setAdding] = useState<Purpose | null>(null);
  const [handed, setHanded] = useState<Handed | null>(null);
  const [rotating, setRotating] = useState<Row | null>(null);
  const [gone, setGone] = useState(false);
  const [error, setError] = useState<unknown>(null);
  const fresh = useJustAdded();
  const purposes = PURPOSES.filter((p) => (place.registry || !p.endsWith("_images")) && (place.bots || p !== "api"));
  // the Clone menu and the registry lead here, on what they are about; once: a reload does not ask again
  const give = params.get("give");
  useEffect(() => {
    if (!give) return;
    setAdding(purposes.find((p) => p === give) ?? purposes[0]);
    setParams((p) => (p.delete("give"), p), { replace: true });
  }, [give]);
  const refresh = () => qc.invalidateQueries({ queryKey: key });
  const revoke = useMutation({ mutationFn: (r: Row) => api.del(`${place.base}/${API[r.kind]}/${r.id}`), onSuccess: refresh, onError: setError });
  const made = (h: Handed) => {
    setHanded(h);
    refresh();
  };
  const close = () => {
    // the row came in behind the window: highlighted once it is in view
    if (handed) fresh.mark(handed.key);
    setAdding(null);
    setHanded(null);
  };
  const row = (r: Row) => (
    <AccessRow key={r.key} r={r} className={fresh.fresh(r.key)}>
      {r.live && r.kind !== "deploy_key" && (
        <button className="btn small" aria-label={t("machine_access.rotate_name", { name: r.name })} onClick={() => setRotating(r)}>
          {t("machine_access.rotate")}
        </button>
      )}
      {!r.revoked && (r.live || r.kind === "deploy_key") && (
        <button
          className="btn small danger"
          aria-label={t("machine_access.revoke_name", { name: r.name })}
          onClick={async () => {
            setError(null);
            if (await confirm({ title: t("machine_access.revoke_title", { name: r.name }), body: t("machine_access.revoke_body"), action: t("machine_access.revoke_access"), danger: true })) revoke.mutate(r);
          }}
        >
          {t("tokens.revoke")}
        </button>
      )}
    </AccessRow>
  );
  return (
    <>
      <ListSection
        id="machine-access"
        title={t("machine_access.title")}
        description={description}
        add={t("machine_access.give")}
        adding={adding !== null}
        onAdd={() => setAdding(purposes[0])}
        onClose={close}
        result={handed && <HowToUse place={place} h={handed} />}
        resultTitle={t("machine_access.given")}
        form={adding && <GiveForm place={place} purposes={purposes} first={adding} onMade={made} onCancel={close} />}
      >
        <ErrorBox error={error} />
        <Q q={list}>
          {(rows) => {
            const live = rows.filter((r) => r.live);
            const ended = rows.filter((r) => !r.live);
            return (
              <>
                {live.length === 0 ? <EmptyRow>{t("machine_access.empty")}</EmptyRow> : <div className="list">{live.map(row)}</div>}
                {ended.length > 0 && (
                  <div>
                    <button type="button" className="link-btn small" aria-expanded={gone} onClick={() => setGone(!gone)}>
                      {t(gone ? "machine_access.hide_ended" : "machine_access.show_ended", { count: ended.length })}
                    </button>
                  </div>
                )}
                {gone && ended.length > 0 && <div className="list">{ended.map(row)}</div>}
              </>
            );
          }}
        </Q>
        {place.jobTokens && (
          <p className="muted small" style={{ margin: 0 }}>
            <Trans t={t} i18nKey="machine_access.jobs" components={{ a: <Link to={place.jobTokens} /> }} />
          </p>
        )}
      </ListSection>
      <Rotate place={place} row={rotating} onClose={() => setRotating(null)} onDone={refresh} />
    </>
  );
}

/** Until when the secret before the last rotation works, while it does. */
const overlapOf = (r: Row) => (r.live && r.previous && Date.parse(r.previous) > Date.now() ? r.previous : null);

/** One machine's access: what it does, whether it is still used, until when. */
function AccessRow({ r, className, children }: { r: Row; className: string; children: ReactNode }) {
  const { t } = useTranslation("settings");
  const now = Date.now();
  const soon = r.live && r.expires && Date.parse(r.expires) - now < SOON;
  const known = r.used || !r.uncounted;
  const idle = r.live && !soon && known && now - Date.parse(r.used ?? r.created) > LONG;
  const overlap = overlapOf(r);
  return (
    <div className={`item wrap access-row${className}`}>
      <div className="grow">
        <div className="row wrap" style={{ gap: 8 }}>
          <strong style={{ overflowWrap: "anywhere" }}>{r.name}</strong>
          <Badge>{t(`machine_access.kind.${r.kind}`)}</Badge>
          {r.role && <Badge>{levelMark(r.role)}</Badge>}
          {soon && (
            <StateBadge tone="warn" icon={Clock}>
              {t("machine_access.soon")}
            </StateBadge>
          )}
          {idle && (
            <StateBadge tone="neutral" icon={Hourglass}>
              {t("machine_access.idle")}
            </StateBadge>
          )}
          {!r.live && (
            <StateBadge tone="neutral" icon={r.revoked ? Ban : Clock}>
              {t(r.revoked ? "tokens.revoked" : "machine_access.expired")}
            </StateBadge>
          )}
        </div>
        <div className="row-meta">
          {r.does.map((d) => (
            <span key={d} className="access-does">
              <About what={d} size={13} />
              {t(`machine_access.does.${d}`)}
            </span>
          ))}
          <span title={r.used ? moment(r.used) : undefined}>{r.used ? t("machine_access.used", { when: ago(r.used) }) : t(known ? "machine_access.never_used" : "machine_access.use_unknown")}</span>
          {r.live && <span title={r.expires ? moment(r.expires) : undefined}>{r.expires ? t("machine_access.expires", { when: until(r.expires) }) : t("machine_access.no_expiry")}</span>}
          {overlap && <span title={moment(overlap)}>{t("machine_access.overlap", { when: until(overlap) })}</span>}
          <code className="small">{r.mark}</code>
        </div>
      </div>
      {children}
    </div>
  );
}

const TERMS = ["30", "90", "365", "never", "date"] as const;
type Term = (typeof TERMS)[number];

/** Until when: 90 days unless chosen otherwise; never is a choice, not what leaving it alone gives. */
function useExpiry() {
  const { t } = useTranslation("settings");
  const [term, setTerm] = useState<Term>("90");
  const [date, setDate] = useState("");
  return {
    ready: term !== "date" || !!date,
    // a date chosen is good until its end
    at: () => (term === "never" ? null : term === "date" ? new Date(`${date}T23:59:59`).toISOString() : new Date(Date.now() + Number(term) * DAY).toISOString()),
    field: (
      <div className="grid2">
        <Field label={t("machine_access.expiry")}>
          <Select
            value={term}
            onChange={(v) => setTerm(v as Term)}
            label={t("machine_access.expiry")}
            options={TERMS.map((v) => ({ value: v, label: v === "never" || v === "date" ? t(`machine_access.terms.${v}`) : t("machine_access.terms.days", { count: Number(v), date: day(new Date(Date.now() + Number(v) * DAY).toISOString()) }) }))}
          />
        </Field>
        {term === "date" && (
          <Field label={t("machine_access.last_day")}>
            <DateField value={date} onChange={setDate} required />
          </Field>
        )}
      </div>
    ),
  };
}

/** The scope each purpose takes. */
const SCOPE = { pull_code: "read_repository", push_code: "write_repository", pull_images: "read_registry", push_images: "write_registry" } as const;

function GiveForm({ place, purposes, first, onMade, onCancel }: { place: Place; purposes: readonly Purpose[]; first: Purpose; onMade: (h: Handed) => void; onCancel: () => void }) {
  const { t } = useTranslation("settings");
  const [purpose, setPurpose] = useState<Purpose>(first);
  const [name, setName] = useState("");
  const [over, setOver] = useState<"https" | "ssh">("https");
  const [publicKey, setPublicKey] = useState("");
  const [guarded, setGuarded] = useState(false);
  const [writes, setWrites] = useState<"read" | "write">("read");
  const [type, setType] = useState<"deploy_token" | "access_token">("deploy_token");
  // chosen here, else what the purpose needs
  const [picked, setPicked] = useState<string | null>(null);
  const [scopes, setScopes] = useState<string[]>([]);
  const expiry = useExpiry();
  const code = purpose === "pull_code" || purpose === "push_code";
  const ssh = code && over === "ssh" && !!place.sshUrl;
  // a deploy token never pushes to a protected branch: a bot with a role does
  const bot = purpose === "api" || (purpose === "other" && type === "access_token") || (purpose === "push_code" && !ssh && guarded);
  const role = picked ?? (purpose === "push_code" ? "maintainer" : purpose === "api" && writes === "write" ? "developer" : "reporter");
  const calls = writes === "write" ? "api" : "read_api";
  const wanted: string[] = purpose === "other" ? scopes : [purpose === "api" ? calls : SCOPE[purpose]];
  const create = useMutation({
    mutationFn: async (): Promise<Handed> => {
      const expires_at = expiry.at();
      if (ssh) {
        const keys = await api.post<S["DeployKey"][]>(`${place.base}/deploy_keys`, { title: name, key: publicKey, can_push: purpose === "push_code", expires_at });
        // newest first; a key it already had is renewed where it was, under its first name
        return { key: `deploy_key${(keys.find((k) => k.title === name) ?? keys[0])?.id}`, name, does: [purpose === "push_code" ? "push_code" : "pull_code"] };
      }
      const made = await api.post<S["NewToken"]>(`${place.base}/${bot ? "access_tokens" : "deploy_tokens"}`, { name, scopes: wanted, expires_at, ...(bot && { access_level: role }) });
      // what was asked for comes first in the commands, though a bot's scope opens more
      const does: Does[] = purpose === "other" ? doesOf(wanted, bot) : [purpose === "api" ? calls : purpose];
      // an access token's row goes by its bot, which the answer names but does not number
      return { key: bot ? `@${made.username}` : `deploy_token${made.id}`, name, does, token: made.token, username: made.username };
    },
    onSuccess: onMade,
  });
  const submit = (e: FormEvent) => {
    e.preventDefault();
    if (ready) create.mutate();
  };
  const choose = (p: Purpose) => {
    setPurpose(p);
    setPicked(null);
    create.reset();
  };
  const ready = !!name.trim() && expiry.ready && (!ssh || !!publicKey.trim()) && wanted.length > 0;
  // below Developer, a bot could neither push nor change much: the form would promise what it cannot do
  const writing = purpose === "push_code" || (purpose === "api" && writes === "write");
  const roles = LEVELS.slice(writing ? LEVELS.indexOf("developer") : 0, LEVELS.indexOf("owner"));
  return (
    <form className="stack" aria-label={t("machine_access.give")} onSubmit={submit}>
      <ErrorBox error={create.error} />
      <FieldGroup label={t("machine_access.purpose")}>
        <Choices
          label={t("machine_access.purpose")}
          value={purpose}
          onChange={choose}
          pairs
          options={purposes.map((p) => ({ value: p, icon: <About what={p} size={16} />, label: t(`machine_access.purposes.${p}.name`), hint: t(`machine_access.purposes.${p}.hint`) }))}
        />
      </FieldGroup>
      <Field label={t("general.name")} hint={t("machine_access.name_hint")}>
        <input
          value={name}
          {...AS_TYPED}
          placeholder={t("machine_access.name_example")}
          onChange={(e) => setName(e.target.value)}
        />
      </Field>
      {code && place.sshUrl && (
        <FieldGroup label={t("machine_access.over")}>
          <Segmented
            label={t("machine_access.over")}
            value={over}
            onChange={setOver}
            options={[
              { value: "https", label: t("machine_access.over_https") },
              { value: "ssh", label: t("machine_access.over_ssh") },
            ]}
          />
        </FieldGroup>
      )}
      {ssh && (
        <>
          <Field label={t("keys.key")} hint={<Trans t={t} i18nKey="machine_access.keygen" components={{ code: <code /> }} />}>
            <textarea
              className="mono"
              placeholder="ssh-ed25519 AAAA…" // not words: an example
              value={publicKey}
              {...AS_TYPED}
              onChange={(e) => setPublicKey(e.target.value)}
            />
          </Field>
          {purpose === "push_code" && <p className="muted small" style={{ margin: 0 }}>{t("machine_access.key_protected")}</p>}
        </>
      )}
      {purpose === "push_code" && !ssh && place.bots && (
        <div className="stack" style={{ gap: 6 }}>
          <Switch
            checked={guarded}
            onChange={setGuarded}
          >
            {t("machine_access.guarded")}
          </Switch>
          <p className="muted small" style={{ margin: 0 }}>{t(guarded ? "machine_access.guarded_on" : "machine_access.guarded_off")}</p>
        </div>
      )}
      {purpose === "api" && (
        <FieldGroup label={t("machine_access.api_access")}>
          <Segmented
            label={t("machine_access.api_access")}
            value={writes}
            onChange={(v) => {
              setWrites(v);
              setPicked(null);
            }}
            options={[
              { value: "read", label: t("machine_access.api_read") },
              { value: "write", label: t("machine_access.api_write") },
            ]}
          />
        </FieldGroup>
      )}
      {purpose === "other" && (
        <>
          {place.bots && (
            <FieldGroup label={t("machine_access.type")}>
              <Segmented
                label={t("machine_access.type")}
                value={type}
                onChange={(v) => {
                  setType(v);
                  setScopes([]);
                }}
                options={[
                  { value: "deploy_token", label: t("machine_access.kind.deploy_token") },
                  { value: "access_token", label: t("machine_access.kind.access_token") },
                ]}
              />
            </FieldGroup>
          )}
          <FieldGroup label={t("machine_access.scopes")}>
            <ScopePicker
              scopes={scopes}
              onChange={setScopes}
              options={bot ? undefined : ["read_repository", "write_repository", ...(place.registry ? ["read_registry", "write_registry"] : [])]}
            />
          </FieldGroup>
        </>
      )}
      {bot && (
        <Field label={t("machine_access.role")} hint={t("machine_access.role_hint")}>
          <LevelSelect value={role} onChange={setPicked} levels={roles} label={t("machine_access.role")} />
        </Field>
      )}
      {expiry.field}
      <FormActions label={t("machine_access.give")} disabled={!ready} busy={create.isPending} onCancel={onCancel} />
    </form>
  );
}

/** A shell word that cannot end early. */
const quoted = (s: string) => `'${s.replaceAll("'", "'\\''")}'`;
/** A Kubernetes object's name out of any other. */
const secretName = (s: string) => slug(s).replace(/[^a-z0-9]+/g, "-").slice(0, 60).replace(/^-+|-+$/g, "") || "forgust";

/** What to paste on the machine, for each thing it does. */
function recipes(place: Place, h: Handed): { id: "git" | "docker" | "kubernetes" | "api"; text: string }[] {
  const out: ReturnType<typeof recipes> = [];
  const { token, username } = h;
  const does = (...d: Does[]) => d.some((x) => h.does.includes(x));
  if (does("read_api", "api") && token) out.push({ id: "api", text: `curl -H ${quoted(`PRIVATE-TOKEN: ${token}`)} ${place.apiUrl}` }); // not words: a command
  if (does("pull_code", "push_code")) {
    if (!token) out.push({ id: "git", text: `git clone ${place.sshUrl}` }); // not words: a command
    else out.push({ id: "git", text: `git clone ${place.httpUrl.replace("://", `://${encodeURIComponent(username ?? "")}:${encodeURIComponent(token)}@`)}` }); // not words: a command
  }
  if (does("pull_images", "push_images") && token && place.registry) {
    const { host, image } = place.registry;
    const verb = does("push_images") ? "push" : "pull";
    out.push({ id: "docker", text: `echo ${quoted(token)} | docker login ${host} -u ${quoted(username ?? "")} --password-stdin\ndocker ${verb} ${image}:latest` }); // not words: commands
    if (does("pull_images"))
      out.push({
        id: "kubernetes",
        text: `kubectl create secret docker-registry ${secretName(h.name)} \\\n  --docker-server=${host} \\\n  --docker-username=${quoted(username ?? "")} \\\n  --docker-password=${quoted(token)}`, // not words: a command
      });
  }
  return out;
}

function HowToUse({ place, h }: { place: Place; h: Handed }) {
  const { t } = useTranslation("settings");
  const all = recipes(place, h);
  const [at, setAt] = useState(all[0]?.id);
  const shown = all.find((r) => r.id === at) ?? all[0];
  return (
    <>
      {h.note && <div className="alert ok">{h.note}</div>}
      {h.token ? <NewSecret token={h.token} username={h.username} /> : <div className="alert ok">{t("machine_access.key_added")}</div>}
      {shown && (
        <div className="stack" style={{ gap: 8 }}>
          <strong>{t("machine_access.on_machine")}</strong>
          {all.length > 1 && <Segmented label={t("machine_access.on_machine")} value={shown.id} onChange={setAt} options={all.map((r) => ({ value: r.id, label: t(`machine_access.recipe.${r.id}`) }))} />}
          <Commands text={shown.text} />
          <p className="muted small" style={{ margin: 0 }}>
            <Trans t={t} i18nKey={`machine_access.recipe_note.${shown.id}`} values={{ secret: secretName(h.name) }} components={{ code: <code /> }} />
          </p>
          {!place.sshUrl && shown.id !== "api" && <p className="muted small" style={{ margin: 0 }}><Trans t={t} i18nKey={shown.id === "git" ? "machine_access.replace_project" : "machine_access.replace_project_image"} components={{ code: <code /> }} /></p>}
        </div>
      )}
    </>
  );
}

const OVERLAPS = ["24", "168", "0"] as const;

/** A new secret under the same name; the one it replaces works a while longer. */
function Rotate({ place, row, onClose, onDone }: { place: Place; row: Row | null; onClose: () => void; onDone: () => void }) {
  const { t } = useTranslation("settings");
  const [handed, setHanded] = useState<Handed | null>(null);
  const close = () => {
    setHanded(null);
    onClose();
  };
  return (
    <FormDialog
      open={row !== null}
      onClose={close}
      title={row ? t("machine_access.rotate_title", { name: row.name }) : ""}
      result={handed && <HowToUse place={place} h={handed} />}
    >
      {row && <RotateForm key={row.key} place={place} row={row} onCancel={close} onMade={(h) => (setHanded(h), onDone())} />}
    </FormDialog>
  );
}

function RotateForm({ place, row, onCancel, onMade }: { place: Place; row: Row; onCancel: () => void; onMade: (h: Handed) => void }) {
  const { t } = useTranslation("settings");
  const expiry = useExpiry();
  const [overlap, setOverlap] = useState<(typeof OVERLAPS)[number]>("24");
  const before = overlapOf(row);
  const rotate = useMutation({
    mutationFn: () => api.post<S["NewToken"]>(`${place.base}/${API[row.kind]}/${row.id}/rotate`, { expires_at: expiry.at(), overlap_hours: Number(overlap) }),
    onSuccess: (n) => onMade({ key: row.key, name: row.name, does: row.does, token: n.token, username: n.username, note: t(`machine_access.rotated.${overlap}`) }),
  });
  return (
    <form
      className="stack"
      onSubmit={(e) => {
        e.preventDefault();
        rotate.mutate();
      }}
    >
      <ErrorBox error={rotate.error} />
      <p className="muted" style={{ margin: 0 }}>{t("machine_access.rotate_about")}</p>
      {before && <div className="alert warn">{t("machine_access.rotate_again", { when: until(before) })}</div>}
      <Field label={t("machine_access.old_secret")} hint={t("machine_access.old_secret_hint")}>
        <Select value={overlap} onChange={(v) => setOverlap(v as (typeof OVERLAPS)[number])} label={t("machine_access.old_secret")} options={OVERLAPS.map((v) => ({ value: v, label: t(`machine_access.overlaps.${v}`) }))} />
      </Field>
      {expiry.field}
      <FormActions label={t("machine_access.rotate_it")} disabled={!expiry.ready} busy={rotate.isPending} onCancel={onCancel} />
    </form>
  );
}
