// What lets a server, a script or another service in: one list over deploy tokens, deploy keys and
// access tokens. Its window is boxes, one for each thing a machine may do: the credential follows.
import { useEffect, useState, type FormEvent, type ReactNode } from "react";
import { Link, useSearchParams } from "react-router-dom";
import { useMutation, useQuery, useQueryClient, type UseMutationResult } from "../api/query";
import { Trans, useTranslation } from "react-i18next";
import { Ban, Bot, Braces, Clock, Code2, Container, Hourglass, KeyRound, LayoutDashboard, Package, Plus, type LucideIcon } from "lucide-react";
import { api, type S } from "../api/client";
import { ago, moment, slug, until } from "../words";
import { localIso } from "../dates";
import type { Give } from "../machineAccessLink";
import { useConfirm } from "../shell/dialog";
import { composing } from "../shell/platform";
import { Boxes, Segmented, Select, type BoxLine } from "./controls";
import { DateField } from "./DateField";
import { FormActions, FormDialog, useJustAdded } from "./FormDialog";
import { uvAdd, uvPublish, uvSignIn } from "./packages";
import { NONE, boxesOf, keyOpens, pick, readsSettings, shown, tied, turn, within, type Credential, type Line, type Rights } from "./machineRights";
import { DoneMark, EmptyRow } from "./settings";
import { AS_TYPED, Badge, Commands, ErrorBox, Field, NewSecret, Q, Section, StateBadge, levelMark } from "./ui";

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
  /** where its Python packages are published, and what uv calls their index; none while they are off */
  packages?: { address: string; index: string } | null;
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
  rights: Rights;
  scopes: string[];
  role?: string;
  /** how it is told apart: a fingerprint, a username */
  mark: string;
  created: string;
  expires?: string | null;
  used?: string | null;
  /** the same of the secret it has now: the one before a rotation goes on working a while */
  secretUsed?: string | null;
  /** its uses were not counted from its first day */
  uncounted: boolean;
  previous?: string | null;
  live: boolean;
  revoked: boolean;
};

/** The window's lines, each by the icon of what it is about, in the list too: the code and the registries
 *  by the menu's. */
const LINES: { line: Line; icon: LucideIcon; boxes: number }[] = [
  { line: "code", icon: Code2, boxes: 3 },
  { line: "images", icon: Container, boxes: 2 },
  { line: "packages", icon: Package, boxes: 2 },
  { line: "project", icon: LayoutDashboard, boxes: 3 },
];

const DAY = 86_400_000;
const SOON = 14 * DAY;
const LONG = 90 * DAY;
/** How often it is asked whether what a window hands over was used, until it was. */
const USE_REFRESH = 2_000;

/** What has access; and `served`, when what the window on screen just gave (`handed`) was last used, asked
 *  again until it was. */
function useAccesses(place: Place, handed: Handed | null) {
  const key = ["machine-access", place.base];
  const served = (rows?: Row[]) => {
    const at = rows?.find((r) => r.key === handed?.key)?.secretUsed;
    return at === handed?.before ? null : at;
  };
  return {
    key,
    served,
    list: useQuery({
      queryKey: key,
      refetchInterval: (q) => (handed && !served(q.state.data) ? USE_REFRESH : false),
      queryFn: async (): Promise<Row[]> => {
        const [keys, deploys, bots] = await Promise.all([
          place.sshUrl ? api.get<S["DeployKey"][]>(`${place.base}/deploy_keys`) : [],
          api.get<S["DeployToken"][]>(`${place.base}/deploy_tokens`),
          place.bots ? api.get<S["AccessTokenDto"][]>(`${place.base}/access_tokens`) : [],
        ]);
        type Dated = { created_at: string; expires_at?: string | null; last_used_at?: string | null };
        const dates = (k: Dated) => ({ created: k.created_at, expires: k.expires_at, used: k.last_used_at });
        const token = (k: S["DeployToken"] | S["AccessTokenDto"], kind: "deploy_token" | "access_token", role?: string) => ({
          ...dates(k),
          kind,
          role,
          name: k.name,
          scopes: k.scopes,
          rights: boxesOf({ kind, scopes: k.scopes, role }),
          secretUsed: k.secret_used_at,
          previous: k.previous_expires_at,
          live: !k.expired && !k.revoked,
          revoked: k.revoked,
        });
        const rows: Row[] = [
          ...keys.map((k): Row => ({ ...dates(k), id: k.id, key: `deploy_key${k.id}`, kind: "deploy_key", name: k.title, rights: { ...NONE, code: k.can_push ? 2 : 1 }, scopes: [], mark: k.fingerprint, secretUsed: k.last_used_at, uncounted: true, live: !k.expired, revoked: false })),
          ...deploys.map((k): Row => ({ ...token(k, "deploy_token"), id: k.id, key: `deploy_token${k.id}`, mark: k.username, uncounted: !k.token_prefix })),
          ...bots.map((k): Row => ({ ...token(k, "access_token", k.access_level), id: k.bot_user_id, key: `@${k.bot_username}`, mark: `@${k.bot_username}`, uncounted: false })),
        ];
        return rows.sort((a, b) => Date.parse(b.created) - Date.parse(a.created));
      },
    }),
  };
}

const API: Record<Row["kind"], string> = { deploy_key: "deploy_keys", deploy_token: "deploy_tokens", access_token: "access_tokens" };

/** What was made: its secret (a token, or the private half of a key made here; one the machine had gives
 *  none), and what it opens, for the commands; `note`, what becomes of the secret it replaces; `before`, the
 *  last use of a key the project had already, which says nothing of this machine. */
type Handed = { key: string; name: string; rights: Rights; scopes: string[]; token?: string; username?: string | null; privateKey?: string; note?: string; before?: string | null };
/** Asks for what a window hands over. */
type Make = UseMutationResult<Handed, Error, () => Promise<Handed>>;

/** The box a link comes for. */
const ASKED: Record<Give, Rights> = { pull_code: { ...NONE, code: 1 }, pull_images: { ...NONE, images: 1 }, pull_packages: { ...NONE, packages: 1 } };

export function MachineAccess({ place, description }: { place: Place; description: string }) {
  const { t } = useTranslation("settings");
  const qc = useQueryClient();
  const confirm = useConfirm();
  const [params, setParams] = useSearchParams();
  // the boxes it starts from
  const [adding, setAdding] = useState<Rights | null>(null);
  const [rotating, setRotating] = useState<Row | null>(null);
  // what either window makes, once: asked for, it cannot be taken back, so both wait for the answer
  const make: Make = useMutation({
    mutationFn: (ask) => ask(),
    onSuccess: (h) => {
      // read before, its row says when the secret this one replaces was used
      qc.setQueryData<Row[]>(key, (rows) => rows?.map((r) => (r.key === h.key ? { ...r, secretUsed: null } : r)));
      refresh();
    },
  });
  const handed = make.data ?? null;
  const { key, list, served } = useAccesses(place, handed);
  const [gone, setGone] = useState(false);
  const [error, setError] = useState<unknown>(null);
  const fresh = useJustAdded();
  // whether assistants are let in: their command shows with the others
  const assistants = useQuery({ queryKey: ["mcp-agents"], queryFn: () => api.get<S["McpAgents"]>("/user/mcp_agents"), enabled: !!(adding || rotating), meta: { later: true } });
  const mcp = assistants.data?.enabled ?? false;
  // the Clone menu and the registry lead here, each for its box; once: a reload does not ask again
  const give = params.get("give");
  useEffect(() => {
    if (!give) return;
    const boxes = ASKED[give as Give] ?? NONE;
    setAdding((boxes.images && !place.registry) || (boxes.packages && !place.packages) ? NONE : boxes);
    setParams((p) => (p.delete("give"), p), { replace: true });
  }, [give]);
  const refresh = () => qc.invalidateQueries({ queryKey: key });
  const revoke = useMutation({ mutationFn: (r: Row) => api.del(`${place.base}/${API[r.kind]}/${r.id}`), onSuccess: refresh, onError: setError });
  const close = () => {
    // the row came in behind the window: highlighted once it is in view
    if (handed && adding) fresh.mark(handed.key);
    setAdding(null);
    setRotating(null);
    make.reset();
  };
  const result = handed && <HowToUse place={place} h={handed} mcp={mcp} />;
  const aside = handed && <Served h={handed} at={served(list.data)} />;
  const row = (r: Row) => (
    <AccessRow key={r.key} r={r} group={!place.sshUrl} className={fresh.fresh(r.key)}>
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
      <Section
        id="machine-access"
        title={t("machine_access.title")}
        description={description}
        actions={
          <>
            <button type="button" className="btn small" onClick={() => setAdding(NONE)}>
              <Plus size={14} /> {t("machine_access.give")}
            </button>
          </>
        }
      >
        <div className="stack">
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
        </div>
      </Section>
      <FormDialog
        open={adding !== null}
        onClose={close}
        keep={make.isPending}
        wide
        title={t(handed ? "machine_access.given" : "machine_access.give")}
        result={result}
        aside={aside}
      >
        {adding && <GiveForm place={place} first={adding} make={make} onCancel={close} />}
      </FormDialog>
      <FormDialog open={rotating !== null} onClose={close} keep={make.isPending} title={rotating ? t("machine_access.rotate_title", { name: rotating.name }) : ""} result={result} aside={aside}>
        {rotating && <RotateForm key={rotating.key} place={place} row={rotating} make={make} onCancel={close} />}
      </FormDialog>
    </>
  );
}

/** Until when the secret before the last rotation works, while it does. */
const overlapOf = (r: Row) => (r.live && r.previous && Date.parse(r.previous) > Date.now() ? r.previous : null);

/** What a bot's role lets its token do that no box says: what a guest sees, the few changes a Reporter makes. */
function beside({ scopes, rights }: Row) {
  if (scopes.includes("api")) return rights.project < 2 ? "api" : null;
  if (scopes.includes("read_api")) return rights.project ? null : "read_api";
  return scopes.includes("mcp") ? "mcp" : null;
}

/** One machine's access: what it does, whether it is still used, until when. */
function AccessRow({ r, group, className, children }: { r: Row; group: boolean; className: string; children: ReactNode }) {
  const { t } = useTranslation("settings");
  const now = Date.now();
  const soon = r.live && r.expires && Date.parse(r.expires) - now < SOON;
  const known = r.used || !r.uncounted;
  const idle = r.live && !soon && known && now - Date.parse(r.used ?? r.created) > LONG;
  const overlap = overlapOf(r);
  const more = beside(r);
  const settings = r.rights.project === 1 && readsSettings(r) ? "_settings" : "";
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
          {LINES.map(
            ({ line, icon: Icon }) =>
              r.rights[line] > 0 && (
                <span key={line} className="access-does">
                  <Icon size={13} aria-hidden />
                  {t(`machine_access.does.${group && line === "project" ? "projects" : line}_${r.rights[line]}${line === "project" ? settings : ""}` as "machine_access.does.code_1")}
                </span>
              ),
          )}
          {more && (
            <span className="access-does">
              {more === "mcp" ? <Bot size={13} aria-hidden /> : <Braces size={13} aria-hidden />}
              {t(`machine_access.does.${more}`)}
            </span>
          )}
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

const TERMS = ["30", "90", "365", "date", "never"] as const;
type Term = (typeof TERMS)[number];
const inDays = (n: number) => {
  const d = new Date();
  d.setDate(d.getDate() + n);
  return localIso(d);
};

/** Until when: for how long, and the last day that comes to, each filling the other, both always there.
 *  90 days unless chosen otherwise: never is a choice, not what leaving it alone gives. */
function useUntil() {
  const { t } = useTranslation("settings");
  const [term, setTerm] = useState<Term>("90");
  const [last, setLast] = useState(() => inDays(90));
  const [chosen, setChosen] = useState(0);
  const choose = (v: Term) => {
    setTerm(v);
    // a length of time brings its day, over what was typed there and is not one, the same one again too
    if (v !== "date") setChosen(chosen + 1);
    setLast(v === "never" ? "" : v === "date" ? last || inDays(90) : inDays(Number(v)));
  };
  const never = term === "never";
  return {
    // its last day is good until its end
    at: () => (never ? null : new Date(`${last}T23:59:59`).toISOString()),
    fields: (
      <div className="two-fields">
        <Field label={t("machine_access.expiry")}>
          <Select
            value={term}
            onChange={(v) => choose(v as Term)}
            label={t("machine_access.expiry")}
            options={TERMS.map((v) => ({ value: v, label: v === "never" || v === "date" ? t(`machine_access.term.${v}`) : t("machine_access.term.days", { count: Number(v) }) }))}
          />
        </Field>
        <Field label={t("machine_access.last_day")}>
          <DateField
            key={chosen}
            value={last}
            onChange={(d) => {
              setTerm("date");
              setLast(d);
            }}
            min={inDays(0)}
            required={!never}
            disabled={never}
          />
        </Field>
      </div>
    ),
  };
}

/** What a machine connects with: a token, over HTTPS, or an SSH key, made here or one it has. */
const WAYS = ["token", "new_key", "own_key"] as const;

/** Every right is a box, always there: a machine may do what is ticked, and nothing else. What it connects
 *  with comes after them; what an SSH key cannot open is grey while one is chosen, and one while it is ticked. */
function GiveForm({ place, first, make, onCancel }: { place: Place; first: Rights; make: Make; onCancel: () => void }) {
  const { t } = useTranslation("settings");
  const [rights, setRights] = useState(first);
  const [way, setWay] = useState<(typeof WAYS)[number]>("token");
  const [name, setName] = useState("");
  const [publicKey, setPublicKey] = useState("");
  const last = useUntil();
  const ssh = way !== "token";
  const wanted = pick(rights);
  const ready = !!wanted && !!name.trim() && (way !== "own_key" || !!publicKey.trim());
  const give = async ({ kind, scopes, role }: Credential): Promise<Handed> => {
    const expires_at = last.at();
    if (!ssh) {
      const made = await api.post<S["NewToken"]>(`${place.base}/${API[kind]}`, { name, scopes, access_level: role, expires_at });
      // an access token's row goes by its bot, which the answer names but does not number
      return { key: role ? `@${made.username}` : `deploy_token${made.id}`, name, rights, scopes, token: made.token, username: made.username };
    }
    const asked = { title: name, can_push: rights.code > 1, expires_at };
    if (way === "new_key") {
      const made = await api.post<S["GeneratedDeployKey"]>(`${place.base}/deploy_keys/generate`, asked);
      return { key: `deploy_key${made.id}`, name, rights, scopes: [], privateKey: made.private_key };
    }
    // one the project had already is renewed where it was, under its first name
    const had = await api.post<S["DeployKey"]>(`${place.base}/deploy_keys`, { ...asked, key: publicKey });
    return { key: `deploy_key${had.id}`, name, rights, scopes: [], before: had.last_used_at };
  };
  const submit = (e: FormEvent) => {
    e.preventDefault();
    // Enter in the key's field asks for it whatever the button is at
    if (ready && !make.isPending) make.mutate(() => give(wanted));
  };
  const group = !place.sshUrl;
  const open = shown(rights);
  const settings = !!wanted && readsSettings(wanted);
  const whole = t(group ? "machine_access.lines.project.names" : "machine_access.lines.project.name");
  const label = (line: Line, n: number) => t(`machine_access.boxes.${line}_${n}.name` as "machine_access.boxes.code_1.name");
  const box = (line: Line, n: number) => {
    // Protected branches and Change settings, the last of their lines, go together: each can be unticked
    const pair = n === 3;
    const contained = !pair && n <= within(rights, line);
    const ruled = pair && line === "code" && !group;
    return {
      label: label(line, n),
      hint: line === "project" && n === 1 && settings ? t("machine_access.settings_too") : t(`machine_access.boxes.${line}_${n}.for` as "machine_access.boxes.code_1.for"),
      unless: ruled ? t("machine_access.by_rule") : undefined,
      shut: ruled && ssh,
      checked: n <= open[line],
      disabled: contained,
      onChange: (on: boolean) => setRights((r) => turn(r, line, on ? n : n - 1)),
      why: !place.bots || (line === "project" && !pair) ? undefined : t("machine_access.with", { name: pair ? label(line === "code" ? "project" : "code", 3) : whole }),
      came: contained || (pair && tied(rights)),
    };
  };
  const about = (line: Line) => (line === "project" && !place.registry && !place.packages ? t("machine_access.lines.project.about_code") : t(`machine_access.lines.${line}.about`));
  const lines: BoxLine[] = LINES.filter(({ line }) => (line === "images" ? place.registry : line === "packages" ? place.packages : line === "code" || place.bots)).map(({ line, icon: Icon, boxes }) => ({
    icon: <Icon size={16} aria-hidden />,
    name: line === "project" ? whole : t(group && line === "code" ? "machine_access.lines.code.names" : `machine_access.lines.${line}.name`),
    about: about(line),
    unless: line === "code" || group ? undefined : t("machine_access.not_ssh"),
    shut: line !== "code" && ssh,
    // a branch's rule names roles: only a bot has one
    boxes: Array.from({ length: line === "code" && !place.bots ? 2 : boxes }, (_, i) => box(line, i + 1)),
  }));
  if (place.sshUrl)
    lines.push({
      icon: <KeyRound size={16} aria-hidden />,
      name: t("machine_access.ways.name"),
      about: t("machine_access.ways.about"),
      one: true,
      boxes: WAYS.map((w) => ({
        label: t(`machine_access.ways.${w}.name`),
        hint: t(`machine_access.ways.${w}.for`),
        checked: way === w,
        disabled: w !== "token" && !keyOpens(rights),
        onChange: () => setWay(w),
      })),
    });
  return (
    <form className="stack" aria-label={t("machine_access.give")} onSubmit={submit}>
      <Boxes lines={lines} />
      <div className={place.sshUrl ? "grid2" : undefined}>
        <Field label={t("general.name")} hint={t("machine_access.name_hint")}>
          <input value={name} {...AS_TYPED} placeholder={t("machine_access.name_example")} onChange={(e) => setName(e.target.value)} />
        </Field>
        {place.sshUrl && (
          <Field label={t("keys.key")} hint={<Trans t={t} i18nKey="machine_access.public_key" components={{ code: <code /> }} />}>
            {/* lines: a file of several keys is refused, not taken for one */}
            <textarea
              className="mono one-line"
              rows={1}
              wrap="off"
              placeholder="ssh-ed25519 AAAA…" // not words: an example
              value={publicKey}
              disabled={way !== "own_key"}
              {...AS_TYPED}
              onChange={(e) => setPublicKey(e.target.value)}
              // left, it shows its start again, as a field does
              onBlur={(e) => (e.currentTarget.scrollLeft = 0)}
              onKeyDown={(e) => {
                if (e.key !== "Enter" || composing(e)) return;
                e.preventDefault();
                e.currentTarget.form?.requestSubmit();
              }}
            />
          </Field>
        )}
      </div>
      {last.fields}
      <ErrorBox error={make.error} />
      <FormActions label={t("machine_access.give")} disabled={!ready} busy={make.isPending} keep onCancel={onCancel} />
    </form>
  );
}

/** A shell word that cannot end early. */
const quoted = (s: string) => `'${s.replaceAll("'", "'\\''")}'`;
/** A name a machine takes, for a file or a Kubernetes object, out of any other. */
const plain = (s: string, or: string) => slug(s).replace(/[^a-z0-9]+/g, "-").slice(0, 60).replace(/^-+|-+$/g, "") || or;
const secretName = (h: Handed) => plain(h.name, "forgust");

/** The file a key made here is kept in on the machine: by the access's name, in a folder of the project's
 *  (never beside the machine's own keys, one of which may have that name). Made again under the same name,
 *  it takes the place of the one before, and the clones there go on; under another, both stay. */
const keyFile = (place: Place, h: Handed) => `~/.ssh/forgust${new URL(place.httpUrl).pathname.replace(/\.git$/, "")}/${plain(h.name, h.key)}`;

type Recipe = { id: "git" | "docker" | "helm" | "kubernetes" | "python" | "api" | "assistant"; text: string; note: "git" | "new_key" | "docker" | "helm_push" | "helm_pull" | "kubernetes" | "python_publish" | "python_install" | "api" | "assistant" };

/** What to paste on the machine, for each thing it was given to do. */
function recipes(place: Place, h: Handed, mcp: boolean): Recipe[] {
  const { token, privateKey, username, rights, scopes } = h;
  if (privateKey) {
    const file = keyFile(place, h);
    // chmod: a file that was there keeps its rights, and ssh refuses a key others can read
    const save = `(umask 077; mkdir -p ${file.replace(/\/[^/]*$/, "")}; cat > ${file}) <<'KEY'\n${privateKey.trimEnd()}\nKEY\nchmod 600 ${file}`; // not words: a command
    return [{ id: "git", text: `${save}\ngit clone -c core.sshCommand='ssh -i ${file} -o IdentitiesOnly=yes' ${place.sshUrl}`, note: "new_key" }]; // not words: a command
  }
  if (!token) return [{ id: "git", text: `git clone ${place.sshUrl}`, note: "git" }]; // not words: a command
  const user = username ?? "";
  const out: Recipe[] = [];
  const git: Recipe = { id: "git", text: `git clone ${place.httpUrl.replace("://", `://${encodeURIComponent(user)}:${encodeURIComponent(token)}@`)}`, note: "git" }; // not words: a command
  if (rights.code) out.push(git);
  if (rights.images && place.registry) {
    const { host, image } = place.registry;
    const pushes = rights.images > 1;
    const login = `login ${host} -u ${quoted(user)} --password-stdin`; // not words: a command
    out.push({ id: "docker", text: `echo ${quoted(token)} | docker ${login}\ndocker ${pushes ? "push" : "pull"} ${image}:latest`, note: "docker" }); // not words: commands
    out.push({ id: "helm", text: `echo ${quoted(token)} | helm registry ${login}\nhelm ${pushes ? `push *.tgz oci://${image}` : `pull oci://${image}/CHART`}`, note: pushes ? "helm_push" : "helm_pull" }); // not words: commands
    if (!pushes)
      out.push({
        id: "kubernetes",
        text: `kubectl create secret docker-registry ${secretName(h)} \\\n  --docker-server=${host} \\\n  --docker-username=${quoted(user)} \\\n  --docker-password=${quoted(token)}`, // not words: a command
        note: "kubernetes",
      });
  }
  if (rights.packages && place.packages) {
    const { address, index } = place.packages;
    out.push(
      rights.packages > 1
        ? { id: "python", text: `export UV_PUBLISH_USERNAME=${quoted(user)} UV_PUBLISH_PASSWORD=${quoted(token)}\n${uvPublish(address)}`, note: "python_publish" } // not words: commands
        : { id: "python", text: `${uvSignIn(index, quoted(user), quoted(token))}\n${uvAdd(index, address, "PACKAGE")}`, note: "python_install" }, // not words: commands
    );
  }
  const calls = scopes.includes("api") || scopes.includes("read_api");
  if (calls) out.push({ id: "api", text: `curl -H ${quoted(`PRIVATE-TOKEN: ${token}`)} ${place.apiUrl}`, note: "api" }); // not words: a command
  if (rights.project > 1 && !rights.code) out.push(git);
  if (mcp && (calls || scopes.includes("mcp")))
    out.push({ id: "assistant", text: `claude mcp add --transport http forgust ${window.location.origin}/api/v4/mcp \\\n  --header "Authorization: Bearer ${token}"`, note: "assistant" }); // not words: a command
  return out;
}

/** Beside Done, whether the machine has come with what it was given: said by itself, nothing waits for it. */
function Served({ h, at }: { h: Handed; at?: string | null }) {
  const { t } = useTranslation("settings");
  const what = h.note ? "rotated" : h.token ? "given" : "key";
  return <DoneMark done={!!at}>{at ? t(`machine_access.served.${what}`, { when: ago(at) }) : t(`machine_access.not_served.${what}`)}</DoneMark>;
}

function HowToUse({ place, h, mcp }: { place: Place; h: Handed; mcp: boolean }) {
  const { t } = useTranslation("settings");
  const all = recipes(place, h, mcp);
  const [at, setAt] = useState(all[0]?.id);
  const code = { code: <code /> };
  return (
    <>
      {h.note && <div className="alert ok">{h.note}</div>}
      {h.token ? (
        <NewSecret token={h.token} username={h.username} />
      ) : h.privateKey ? (
        <NewSecret token={h.privateKey} note={t("machine_access.copy_key")} />
      ) : (
        <div className="alert ok">{t("machine_access.key_added")}</div>
      )}
      {all.length > 0 && (
        <div className="stack" style={{ gap: 8 }}>
          <strong>{t("machine_access.on_machine")}</strong>
          {all.length > 1 && (
            <div className="recipe-tabs">
              <Segmented label={t("machine_access.on_machine")} value={at} onChange={setAt} options={all.map((r) => ({ value: r.id, label: t(`machine_access.recipe.${r.id}`) }))} />
            </div>
          )}
          <div className="recipes">
            {all.map((r) => (
              <div key={r.id} className="stack" style={{ gap: 8 }} inert={r.id !== at}>
                <Commands text={r.text} />
                <p className="muted small" style={{ margin: 0 }}>
                  <Trans t={t} i18nKey={`machine_access.recipe_note.${r.note}`} values={{ secret: secretName(h), file: keyFile(place, h) }} components={code} />
                </p>
                {/* not words: what a group's addresses hold in place of a project's path */}
                {/(\/|%2F)PROJECT/.test(r.text) && (
                  <p className="muted small" style={{ margin: 0 }}>
                    <Trans t={t} i18nKey={r.id === "git" ? "machine_access.replace_project" : r.id === "python" ? "machine_access.replace_project_id" : "machine_access.replace_project_image"} components={code} />
                  </p>
                )}
              </div>
            ))}
          </div>
        </div>
      )}
    </>
  );
}

const OVERLAPS = ["24", "168", "0"] as const;

/** A new secret under the same name; the one it replaces works a while longer. */
function RotateForm({ place, row, make, onCancel }: { place: Place; row: Row; make: Make; onCancel: () => void }) {
  const { t } = useTranslation("settings");
  const last = useUntil();
  const [overlap, setOverlap] = useState<(typeof OVERLAPS)[number]>("24");
  const before = overlapOf(row);
  const rotate = async (): Promise<Handed> => {
    const made = await api.post<S["NewToken"]>(`${place.base}/${API[row.kind]}/${row.id}/rotate`, { expires_at: last.at(), overlap_hours: Number(overlap) });
    return { key: row.key, name: row.name, rights: row.rights, scopes: row.scopes, token: made.token, username: made.username, note: t(`machine_access.rotated.${overlap}`) };
  };
  return (
    <form
      className="stack"
      onSubmit={(e) => {
        e.preventDefault();
        make.mutate(rotate);
      }}
    >
      <ErrorBox error={make.error} />
      <p className="muted" style={{ margin: 0 }}>{t("machine_access.rotate_about")}</p>
      {before && <div className="alert warn">{t("machine_access.rotate_again", { when: until(before) })}</div>}
      <Field label={t("machine_access.old_secret")} hint={t("machine_access.old_secret_hint")}>
        <Select value={overlap} onChange={(v) => setOverlap(v as (typeof OVERLAPS)[number])} label={t("machine_access.old_secret")} options={OVERLAPS.map((v) => ({ value: v, label: t(`machine_access.overlaps.${v}`) }))} />
      </Field>
      {last.fields}
      <FormActions label={t("machine_access.rotate_it")} busy={make.isPending} keep onCancel={onCancel} />
    </form>
  );
}
