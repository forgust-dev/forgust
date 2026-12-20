import { useState } from "react";
import { Link } from "react-router-dom";
import { Commands, CopyField, FieldGroup, Section } from "../components/ui";
import { Segmented, Select } from "../components/controls";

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

/** Your settings → AI assistants: how to connect one over MCP. */
export function Assistants() {
  return (
    <div className="settings-page">
      <Connect />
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
