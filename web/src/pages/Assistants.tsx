import { useState } from "react";
import { Link, useNavigate, useParams } from "react-router-dom";
import i18next, { type TFunction } from "i18next";
import { Trans, useTranslation } from "react-i18next";
import { useInfiniteQuery, useQuery, useQueryClient } from "../api/query";
import { CircleAlert, Pencil } from "lucide-react";
import { api, qs, type S } from "../api/client";
import { ago, inLocale, moment } from "../words";
import { Badge, Commands, CopyField, FieldGroup, MoreFailed, Q, Section } from "../components/ui";
import { Segmented, Select } from "../components/controls";
import { EmptyRow } from "../components/settings";
import { useAct } from "../shell/toast";
import { useConfirm } from "../shell/dialog";

type How = "browser" | "token";

/** A time of day, as the reader's own form of the language chosen writes it. */
const timeOf = (at: string) => {
  const lng = i18next.language;
  return new Date(at).toLocaleTimeString([...navigator.languages.filter((l) => l.startsWith(`${lng}-`)), lng], { hour: "2-digit", minute: "2-digit" });
};

type Words = TFunction<"account">;
type Setup = (url: string, how: How, t: Words) => { text: string; then?: string };

/** An assistant set up by a JSON settings file: `forgust` under `root`, its address under `urlKey`;
 *  with a token, an Authorization header (each file's own way of naming a variable, where it has one).
 *  `then`: where it goes, and how to sign in. */
function jsonSetup(root: string, extra: object, urlKey: string, bearer: (t: Words) => string, then: (how: How, t: Words) => string): Setup {
  return (url, how, t) => ({
    text: JSON.stringify({ [root]: { forgust: { ...extra, [urlKey]: url, ...(how === "token" ? { headers: { Authorization: bearer(t) } } : {}) } } }, null, 2),
    then: then(how, t),
  });
}

const yourToken = (t: Words) => `Bearer <${t("assistants.your_token")}>`; // not words: a header
const COPILOT_FILE = "~/.copilot/mcp-config.json";
const GEMINI_FILE = "~/.gemini/settings.json";

/** How each assistant adds a remote MCP server, from its own documentation: signing in through the
 *  browser (OAuth, the server's metadata says where), or with a token in a header. */
const ASSISTANTS: { id: string; name: string; setup: Setup }[] = [
  {
    id: "claude-code",
    name: "Claude Code", // not words: a product
    setup: (url, how, t) =>
      how === "browser"
        ? { text: `claude mcp add --transport http forgust ${url}`, then: t("assistants.then.claude_code") } // not words: a command
        : { text: `claude mcp add --transport http forgust ${url} \\\n  --header "Authorization: Bearer $FORGUST_TOKEN"` }, // not words: a command
  },
  {
    id: "opencode",
    name: "OpenCode", // not words: a product
    setup: (url, how, t) =>
      how === "browser"
        ? { text: `opencode mcp add forgust --url ${url}\nopencode mcp auth forgust` } // not words: a command
        : {
            text: JSON.stringify(
              { mcp: { servers: { forgust: { type: "remote", url, oauth: false, headers: { Authorization: "Bearer {env:FORGUST_TOKEN}" } } } } }, // not words: a header
              null,
              2,
            ),
            then: t("assistants.in_file", { file: "opencode.jsonc" }),
          },
  },
  {
    id: "codex",
    name: "Codex CLI", // not words: a product
    setup: (url, how, t) =>
      how === "browser"
        ? { text: `codex mcp add forgust --url ${url}\ncodex mcp login forgust` } // not words: a command
        : { text: `[mcp_servers.forgust]\nurl = "${url}"\nbearer_token_env_var = "FORGUST_TOKEN"`, then: t("assistants.in_file", { file: "~/.codex/config.toml" }) }, // not words: a configuration
  },
  {
    id: "vscode",
    name: "VS Code (Copilot)", // not words: a product
    setup: jsonSetup(
      "mcpServers",
      { type: "http" },
      "url",
      () => "Bearer ${FORGUST_TOKEN}", // not words: a header
      (how, t) => t(how === "browser" ? "assistants.then.vscode" : "assistants.in_file", { file: COPILOT_FILE }),
    ),
  },
  {
    id: "gemini",
    name: "Gemini CLI", // not words: a product
    setup: jsonSetup("mcpServers", {}, "httpUrl", yourToken, (how, t) => t(how === "browser" ? "assistants.then.gemini" : "assistants.in_file", { file: GEMINI_FILE })),
  },
  {
    id: "zed",
    name: "Zed", // not words: a product
    setup: jsonSetup("context_servers", {}, "url", yourToken, (how, t) => t(how === "browser" ? "assistants.then.zed" : "assistants.then.zed_token")),
  },
];

/** Your settings → AI assistants: how to connect one over MCP, and the ones connected. */
export function Assistants() {
  const { t } = useTranslation("account");
  const list = useQuery({
    queryKey: ["mcp-agents"],
    queryFn: () => api.get<S["McpAgents"]>("/user/mcp_agents"),
    // who is at work now: the list follows while it is open
    refetchInterval: 15_000,
  });
  return (
    <div className="settings-page">
      {list.data && !list.data.enabled && (
        <div className="banner">
          <CircleAlert size={16} aria-hidden />
          <span className="grow">{t("assistants.off")}</span>
        </div>
      )}
      <Connect />
      <Section
        id="connected"
        title={t("assistants.connected")}
        description={t("assistants.connected_about")}
      >
        <Q q={list}>{(d) => <AgentRows agents={d.agents} />}</Q>
      </Section>
    </div>
  );
}

function Connect() {
  const { t } = useTranslation("account");
  const url = `${location.origin}/api/v4/mcp`;
  const [id, setId] = useState(ASSISTANTS[0].id);
  const [how, setHow] = useState<How>("browser");
  const assistant = ASSISTANTS.find((a) => a.id === id) ?? ASSISTANTS[0];
  const { text, then } = assistant.setup(url, how, t);
  return (
    <Section
      id="connect"
      title={t("assistants.connect")}
      description={t("assistants.connect_about")}
    >
      <div className="stack">
        <FieldGroup label={t("assistants.address")}>
          <CopyField value={url} />
        </FieldGroup>
        <div className="grid2">
          <FieldGroup label={t("assistants.assistant")}>
            <Select label={t("assistants.assistant")} value={id} onChange={setId} options={ASSISTANTS.map((a) => ({ value: a.id, label: a.name }))} />
          </FieldGroup>
          <FieldGroup label={t("assistants.how")}>
            <Segmented
              label={t("assistants.how")}
              value={how}
              onChange={setHow}
              options={[
                { value: "browser", label: t("assistants.in_browser") },
                { value: "token", label: t("assistants.with_token") },
              ]}
            />
          </FieldGroup>
        </div>
        <FieldGroup label={t(text.startsWith("{") || text.startsWith("[") ? "assistants.configuration" : "assistants.command")}>
          <Commands text={text} />
        </FieldGroup>
        {then && <p className="muted small" style={{ margin: 0 }}>{then}</p>}
        <p className="muted small" style={{ margin: 0 }}>
          {how === "browser" ? (
            t("assistants.browser_note")
          ) : (
            <Trans t={t} i18nKey="assistants.token_note" components={{ a: <Link to="/profile/tokens" />, code: <code /> }} />
          )}
        </p>
      </div>
    </Section>
  );
}

/** Whether an assistant's token may change things (`api`, or OAuth's `mcp_write`). */
const writes = (a: S["McpAgent"]) => a.scopes.includes("api") || a.scopes.includes("mcp_write");

/** An assistant's name with its access and whether it is at work, as badges. */
function AgentName({ a, active, link }: { a: S["McpAgent"]; active: boolean; link?: boolean }) {
  const { t } = useTranslation("account");
  const name = <strong>{a.client ?? a.name}</strong>;
  return (
    <span className="row wrap" style={{ gap: 6, display: "inline-flex" }}>
      {link ? <Link to={`/profile/assistants/${a.id}`}>{name}</Link> : name}
      <Badge>{t(writes(a) ? "assistants.read_write" : "assistants.read_only")}</Badge>
      {active && <Badge>{t("assistants.at_work")}</Badge>}
    </span>
  );
}

/** How an assistant connected, and when it last called. */
function AgentFacts({ a }: { a: S["McpAgent"] }) {
  const { t } = useTranslation("account");
  return (
    <>
      <div className="small muted">
        {a.oauth ? t("assistants.by_browser") : <>{t("assistants.by_token", { name: a.name })}{a.token_prefix && <code className="faint"> {a.token_prefix}…</code>}</>} ·{" "}
        <Trans t={t} i18nKey="assistants.last_call" components={{ when: <span title={moment(a.last_used_at)}>{ago(a.last_used_at)}</span> }} />
      </div>
    </>
  );
}

/** Disconnect: revokes the assistant's token (and with it an OAuth client's refresh). */
function useDisconnect(then?: () => void) {
  const { t } = useTranslation("account");
  const qc = useQueryClient();
  const confirm = useConfirm();
  const act = useAct(() => {
    qc.invalidateQueries({ queryKey: ["mcp-agents"] });
    qc.invalidateQueries({ queryKey: ["pats"] });
    then?.();
  });
  // its token is revoked: taking access away asks first
  return async (a: S["McpAgent"]) => {
    const name = a.client ?? a.name;
    if (await confirm({ title: t("assistants.disconnect_ask", { name }), body: t("assistants.disconnect_body"), action: t("assistants.disconnect"), danger: true }))
      await act(() => api.del(`/user/tokens/${a.id}`), t("assistants.disconnected", { name }));
  };
}

/** Calls, one a line: when, the tool, the project and what it was about. */
function CallLines({ calls, when = (c) => ago(c.at) }: { calls: S["McpCall"][]; when?: (c: S["McpCall"]) => string }) {
  const { t } = useTranslation("account");
  return (
    <ul className="mcp-calls">
      {calls.map((c) => (
        <li key={c.id} className="small">
          <span className="faint nowrap" title={moment(c.at)}>
            {when(c)}
          </span>{" "}
          <code>{c.tool}</code>
          {c.write && <Pencil size={12} aria-label={t("assistants.changes_things")} className="mcp-write" />}
          {c.project && (
            <>
              {" "}
              <Trans t={t} i18nKey="assistants.in_project" components={{ project: <Link to={`/${c.project}`}>{c.project}</Link> }} />
            </>
          )}
          {c.target && <span className="muted"> {c.target}</span>}
          {!c.ok && <span className="mcp-failed"> {t("assistants.call_failed")}</span>}
        </li>
      ))}
    </ul>
  );
}

/** Each connected assistant: what it is, its access, its last calls, and its page for the rest. */
function AgentRows({ agents }: { agents: S["McpAgentActivity"][] }) {
  const { t } = useTranslation("account");
  const disconnect = useDisconnect();
  if (agents.length === 0) return <EmptyRow>{t("assistants.none")}</EmptyRow>;
  return (
    <div className="list">
      {agents.map(({ agent: a, active, calls }) => (
        <div className="item wrap mcp-agent" key={a.id}>
          <div className="grow" style={{ minWidth: 0 }}>
            <AgentName a={a} active={active} link />
            <AgentFacts a={a} />
            {calls.length > 0 && <CallLines calls={calls} />}
            <Link className="small" to={`/profile/assistants/${a.id}`}>
              {t("assistants.all_activity")}
            </Link>
          </div>
          <button type="button" className="btn small danger" onClick={() => disconnect(a)}>
            {t("assistants.disconnect")}
          </button>
        </div>
      ))}
    </div>
  );
}

type Shown = "all" | "write" | "failed";

/** Your settings → AI assistants → one of them: its calls of the last 7 days, by day. */
export function AssistantActivity() {
  const { t } = useTranslation("account");
  const { id } = useParams();
  const nav = useNavigate();
  const [shown, setShown] = useState<Shown>("all");
  const pages = useInfiniteQuery({
    queryKey: ["mcp-agent", id],
    queryFn: ({ pageParam }) => api.get<S["McpAgentCalls"]>(`/user/mcp_agents/${id}${qs({ before: pageParam })}`),
    initialPageParam: undefined as number | undefined,
    getNextPageParam: (last) => last.next ?? undefined,
    refetchInterval: 15_000,
  });
  const disconnect = useDisconnect(() => nav("/profile/assistants"));
  const first = pages.data?.pages[0];
  const calls = (pages.data?.pages ?? []).flatMap((p) => p.calls).filter((c) => shown === "all" || (shown === "write" ? c.write : !c.ok));
  // by day, the most recent first
  const days = new Map<string, S["McpCall"][]>();
  for (const c of calls) {
    const day = inLocale(new Date(c.at), { weekday: "long", day: "numeric", month: "long" });
    days.set(day, [...(days.get(day) ?? []), c]);
  }
  return (
    <div className="settings-page">
      <Link className="small" to="/profile/assistants">
        {t("assistants.back")}
      </Link>
      <Q q={pages}>
        {() =>
          first && (
            <>
              <Section
                id="assistant"
                title={<AgentName a={first.agent} active={first.active} />}
                description={t("assistants.calls_about")}
                actions={
                  <button type="button" className="btn small danger" onClick={() => disconnect(first.agent)}>
                    {t("assistants.disconnect")}
                  </button>
                }
              >
                <AgentFacts a={first.agent} />
              </Section>
              <Section id="activity" title={t("assistants.activity")}>
                <div className="stack">
                  <Segmented
                    label={t("assistants.shown")}
                    value={shown}
                    onChange={setShown}
                    options={[
                      { value: "all", label: t("assistants.all") },
                      { value: "write", label: t("assistants.changes") },
                      { value: "failed", label: t("assistants.failed") },
                    ]}
                  />
                  {days.size === 0 && <EmptyRow>{t(shown === "all" ? "assistants.no_call" : "assistants.no_match")}</EmptyRow>}
                  {[...days].map(([day, list]) => (
                    <div key={day}>
                      <h3 className="mcp-day">{day}</h3>
                      <CallLines calls={list} when={(c) => timeOf(c.at)} />
                    </div>
                  ))}
                  <MoreFailed q={pages} />
                  {pages.hasNextPage && (
                    <div>
                      <button type="button" className="btn small" disabled={pages.isFetchingNextPage} onClick={() => pages.fetchNextPage()}>
                        {t("assistants.more")}
                      </button>
                    </div>
                  )}
                </div>
              </Section>
            </>
          )
        }
      </Q>
    </div>
  );
}
