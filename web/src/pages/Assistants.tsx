import { useState } from "react";
import { Link, useNavigate, useParams } from "react-router-dom";
import { useInfiniteQuery, useQuery, useQueryClient } from "@tanstack/react-query";
import { CircleAlert, Pencil } from "lucide-react";
import { api, qs, timeAgo, type S } from "../api/client";
import { Badge, Commands, CopyField, FieldGroup, Q, Section } from "../components/ui";
import { Segmented, Select } from "../components/controls";
import { EmptyRow } from "../components/settings";
import { useAct } from "../shell/toast";
import { useConfirm } from "../shell/dialog";

type How = "browser" | "token";

/** An assistant set up by a JSON settings file: `forgust` under `root`, its address under `urlKey`;
 *  with a token, an Authorization header (each file's own way of naming a variable, where it has one). */
function jsonSetup(file: string, root: string, extra: object, urlKey: string, bearer: string, signIn: string) {
  return (url: string, how: How) => ({
    text: JSON.stringify({ [root]: { forgust: { ...extra, [urlKey]: url, ...(how === "token" ? { headers: { Authorization: bearer } } : {}) } } }, null, 2),
    then: how === "browser" ? `In ${file}. ${signIn}` : `In ${file}.`,
  });
}

/** How each assistant adds a remote MCP server, from its own documentation: signing in through the
 *  browser (OAuth, the server's metadata says where), or with a token in a header. */
const ASSISTANTS: { id: string; name: string; setup: (url: string, how: How) => { text: string; then?: string } }[] = [
  {
    id: "claude-code",
    name: "Claude Code",
    setup: (url, how) =>
      how === "browser"
        ? { text: `claude mcp add --transport http forgust ${url}`, then: "Then, in Claude Code, run /mcp and choose forgust to sign in." }
        : { text: `claude mcp add --transport http forgust ${url} \\\n  --header "Authorization: Bearer $FORGUST_TOKEN"` },
  },
  {
    id: "opencode",
    name: "OpenCode",
    setup: (url, how) =>
      how === "browser"
        ? { text: `opencode mcp add forgust --url ${url}\nopencode mcp auth forgust` }
        : {
            text: JSON.stringify(
              { mcp: { servers: { forgust: { type: "remote", url, oauth: false, headers: { Authorization: "Bearer {env:FORGUST_TOKEN}" } } } } },
              null,
              2,
            ),
            then: "In opencode.jsonc.",
          },
  },
  {
    id: "codex",
    name: "Codex CLI",
    setup: (url, how) =>
      how === "browser"
        ? { text: `codex mcp add forgust --url ${url}\ncodex mcp login forgust` }
        : { text: `[mcp_servers.forgust]\nurl = "${url}"\nbearer_token_env_var = "FORGUST_TOKEN"`, then: "In ~/.codex/config.toml." },
  },
  {
    id: "vscode",
    name: "VS Code (Copilot)",
    setup: jsonSetup("~/.copilot/mcp-config.json", "mcpServers", { type: "http" }, "url", "Bearer ${FORGUST_TOKEN}", "Or run MCP: Add Server, choose HTTP, then Global and Copilot Global. Sign in when it asks."),
  },
  {
    id: "gemini",
    name: "Gemini CLI",
    setup: jsonSetup("~/.gemini/settings.json", "mcpServers", {}, "httpUrl", "Bearer <your token>", "Then, in Gemini CLI, run /mcp auth forgust."),
  },
  {
    id: "zed",
    name: "Zed",
    setup: jsonSetup("Zed's settings.json", "context_servers", {}, "url", "Bearer <your token>", "Zed asks you to sign in."),
  },
];

/** Your settings → AI assistants: how to connect one over MCP, and the ones connected. */
export function Assistants() {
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
          <CircleAlert size={16} aria-hidden /> An administrator turned the MCP server off: assistants cannot connect until it is back on.
        </div>
      )}
      <Connect />
      <Section
        id="connected"
        title="Connected assistants"
        description="The assistants that used your account over MCP, and their last calls: the tool, the project and what it was about, never what they read or wrote. Each one's page has its last 7 days. Disconnecting one revokes its token."
      >
        <Q q={list}>{(d) => <AgentRows agents={d.agents} />}</Q>
      </Section>
    </div>
  );
}

function Connect() {
  const url = `${location.origin}/api/v4/mcp`;
  const [id, setId] = useState(ASSISTANTS[0].id);
  const [how, setHow] = useState<How>("browser");
  const assistant = ASSISTANTS.find((a) => a.id === id) ?? ASSISTANTS[0];
  const { text, then } = assistant.setup(url, how);
  return (
    <Section
      id="connect"
      title="Connect an assistant"
      description="AI assistants reach Forgust over MCP: they read projects, issues, merge requests and pipelines, and with your leave change them, as you."
    >
      <div className="stack">
        <FieldGroup label="MCP server address">
          <CopyField value={url} />
        </FieldGroup>
        <div className="grid2">
          <FieldGroup label="Assistant">
            <Select label="Assistant" value={id} onChange={setId} options={ASSISTANTS.map((a) => ({ value: a.id, label: a.name }))} />
          </FieldGroup>
          <FieldGroup label="How it signs in">
            <Segmented
              label="How it signs in"
              value={how}
              onChange={setHow}
              options={[
                { value: "browser", label: "In the browser" },
                { value: "token", label: "With a token" },
              ]}
            />
          </FieldGroup>
        </div>
        <FieldGroup label={text.startsWith("{") || text.startsWith("[") ? "Configuration" : "Command"}>
          <Commands text={text} />
        </FieldGroup>
        {then && <p className="muted small" style={{ margin: 0 }}>{then}</p>}
        <p className="muted small" style={{ margin: 0 }}>
          {how === "browser" ? (
            <>It asks which access to give: read-only, or read-write. Use a token instead where no browser can open (a server, a container).</>
          ) : (
            <>
              Create the token under <Link to="/profile/tokens">Access tokens</Link>: <code>mcp</code> to read, <code>api</code> to change things too. Set{" "}
              <code>FORGUST_TOKEN</code> to it where the assistant runs.
            </>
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
  const name = <strong>{a.client ?? a.name}</strong>;
  return (
    <span className="row wrap" style={{ gap: 6, display: "inline-flex" }}>
      {link ? <Link to={`/profile/assistants/${a.id}`}>{name}</Link> : name}
      <Badge>{writes(a) ? "read-write" : "read-only"}</Badge>
      {active && <Badge>at work now</Badge>}
    </span>
  );
}

/** How an assistant connected, and when it last called. */
function AgentFacts({ a }: { a: S["McpAgent"] }) {
  return (
    <>
      <div className="small muted">
        {a.oauth ? "signed in through the browser" : <>token {a.name}{a.token_prefix && <code className="faint"> {a.token_prefix}…</code>}</>} · last call{" "}
        <span title={new Date(a.last_used_at).toLocaleString()}>{timeAgo(a.last_used_at)}</span>
      </div>
    </>
  );
}

/** Disconnect: revokes the assistant's token (and with it an OAuth client's refresh). */
function useDisconnect(then?: () => void) {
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
    if (await confirm({ title: `Disconnect ${name}?`, body: "It loses access at once: its token is revoked.", action: "Disconnect", danger: true }))
      await act(() => api.del(`/user/tokens/${a.id}`), `${name} disconnected`);
  };
}

/** Calls, one a line: when, the tool, the project and what it was about. */
function CallLines({ calls, when = (c) => timeAgo(c.at) }: { calls: S["McpCall"][]; when?: (c: S["McpCall"]) => string }) {
  return (
    <ul className="mcp-calls">
      {calls.map((c) => (
        <li key={c.id} className="small">
          <span className="faint nowrap" title={new Date(c.at).toLocaleString()}>
            {when(c)}
          </span>{" "}
          <code>{c.tool}</code>
          {c.write && <Pencil size={12} aria-label="changes things" className="mcp-write" />}
          {c.project && (
            <>
              {" "}
              in <Link to={`/${c.project}`}>{c.project}</Link>
            </>
          )}
          {c.target && <span className="muted"> {c.target}</span>}
          {!c.ok && <span className="mcp-failed"> failed</span>}
        </li>
      ))}
    </ul>
  );
}

/** Each connected assistant: what it is, its access, its last calls, and its page for the rest. */
function AgentRows({ agents }: { agents: S["McpAgentActivity"][] }) {
  const disconnect = useDisconnect();
  if (agents.length === 0) return <EmptyRow>No assistant has connected yet.</EmptyRow>;
  return (
    <div className="list">
      {agents.map(({ agent: a, active, calls }) => (
        <div className="item wrap mcp-agent" key={a.id}>
          <div className="grow" style={{ minWidth: 0 }}>
            <AgentName a={a} active={active} link />
            <AgentFacts a={a} />
            {calls.length > 0 && <CallLines calls={calls} />}
            <Link className="small" to={`/profile/assistants/${a.id}`}>
              All its activity
            </Link>
          </div>
          <button type="button" className="btn small danger" onClick={() => disconnect(a)}>
            Disconnect
          </button>
        </div>
      ))}
    </div>
  );
}

type Shown = "all" | "write" | "failed";

/** Your settings → AI assistants → one of them: its calls of the last 7 days, by day. */
export function AssistantActivity() {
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
    const day = new Date(c.at).toLocaleDateString(undefined, { weekday: "long", day: "numeric", month: "long" });
    days.set(day, [...(days.get(day) ?? []), c]);
  }
  return (
    <div className="settings-page">
      <Link className="small" to="/profile/assistants">
        ← AI assistants
      </Link>
      <Q q={pages}>
        {() =>
          first && (
            <>
              <Section
                id="assistant"
                title={<AgentName a={first.agent} active={first.active} />}
                description="Its calls of the last 7 days: the tool, the project and what it was about, never what it read or wrote."
                actions={
                  <button type="button" className="btn small danger" onClick={() => disconnect(first.agent)}>
                    Disconnect
                  </button>
                }
              >
                <AgentFacts a={first.agent} />
              </Section>
              <Section id="activity" title="Activity">
                <div className="stack">
                  <Segmented
                    label="Calls shown"
                    value={shown}
                    onChange={setShown}
                    options={[
                      { value: "all", label: "All" },
                      { value: "write", label: "Changes" },
                      { value: "failed", label: "Failed" },
                    ]}
                  />
                  {days.size === 0 && <EmptyRow>{shown === "all" ? "No call in the last 7 days." : "None among the calls loaded."}</EmptyRow>}
                  {[...days].map(([day, list]) => (
                    <div key={day}>
                      <h3 className="mcp-day">{day}</h3>
                      <CallLines calls={list} when={(c) => new Date(c.at).toLocaleTimeString(undefined, { hour: "2-digit", minute: "2-digit" })} />
                    </div>
                  ))}
                  {pages.hasNextPage && (
                    <div>
                      <button type="button" className="btn small" disabled={pages.isFetchingNextPage} onClick={() => pages.fetchNextPage()}>
                        Load more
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
