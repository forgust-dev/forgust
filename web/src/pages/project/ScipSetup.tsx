import { useState } from "react";
import { FormDialog } from "../../components/FormDialog";
import { CopyLabel, FilterTabs, useCopy } from "../../components/ui";
import type { Ctx } from "./Project";

/**
 * How to make code navigation exact: a CI job that uploads a SCIP index of the code
 * (`artifacts:reports:scip`), one per indexer, for `.gitlab-ci.yml` or `.forgust/workflows`.
 */

type Indexer = { key: string; name: string; languages: string[]; image: string; steps: string[] };

const INDEXERS: Indexer[] = [
  { key: "rust", name: "Rust", languages: ["Rust"], image: "rust:1.92", steps: ["rustup component add rust-analyzer", "rust-analyzer scip ."] },
  // without a tsconfig.json (plain JavaScript), add --infer-tsconfig
  { key: "typescript", name: "TypeScript, JavaScript", languages: ["TypeScript", "TSX", "JavaScript"], image: "node:22", steps: ["npm ci", "npx -y @sourcegraph/scip-typescript index"] },
  {
    key: "python",
    name: "Python",
    languages: ["Python"],
    image: "python:3.12",
    steps: [
      "apt-get update -q && apt-get install -yq nodejs npm",
      "if [ -f requirements.txt ]; then pip install -q -r requirements.txt; fi",
      "npx -y @sourcegraph/scip-python index . --project-name {project}",
    ],
  },
  { key: "java", name: "Java, Kotlin, Scala", languages: ["Java", "Kotlin", "Scala"], image: "sourcegraph/scip-java:latest", steps: ["scip-java index"] },
  { key: "go", name: "Go", languages: ["Go"], image: "golang:1.23", steps: ["go install github.com/sourcegraph/scip-go/cmd/scip-go@latest", "scip-go"] },
];

type Syntax = "gitlab" | "workflows";

/** The job, in either CI file: they differ in their head, how a step and the expiry are written, and indentation. */
function snippet(ix: Indexer, syntax: Syntax, project: string): string {
  const gitlab = syntax === "gitlab";
  const pad = gitlab ? "  " : "    ";
  const head = gitlab ? ["code-nav:"] : ["name: code-nav", "on:", "  push:", "  merge_request:", "jobs:", "  scip:"];
  return [
    ...head,
    `${pad}image: ${ix.image}`,
    `${pad}${gitlab ? "script" : "steps"}:`,
    ...ix.steps.map((s) => `${pad}  - ${gitlab ? "" : "run: "}${s.replace("{project}", project)}`),
    `${pad}artifacts:`,
    `${pad}  ${gitlab ? "expire_in" : "expire-in"}: 30 days`,
    `${pad}  reports:`,
    `${pad}    scip: index.scip`,
  ].join("\n");
}

/** The indexer for a language (code search's name of it), if there is one. */
export const indexerFor = (language?: string | null) => INDEXERS.find((ix) => language && ix.languages.includes(language));

export function ScipSetup({ ctx, language, onClose }: { ctx: Ctx; language: string | null; onClose: () => void }) {
  const [key, setKey] = useState(indexerFor(language)?.key ?? INDEXERS[0].key);
  const [syntax, setSyntax] = useState<Syntax>("gitlab");
  const [copied, copy] = useCopy();
  const ix = INDEXERS.find((i) => i.key === key) ?? INDEXERS[0];
  const text = snippet(ix, syntax, ctx.p.path);
  return (
    <FormDialog open onClose={onClose} title="Make code navigation exact">
      <div className="stack" style={{ gap: 8 }}>
        <span className="small">
          A CI job that indexes the code with its compiler's tools makes go to definition and references exact, with each symbol's documentation. Each pipeline indexes its commit; a later commit uses the
          latest index for the files it did not change.
        </span>
        <FilterTabs label="Language" value={key} onChange={setKey} options={INDEXERS.map((i) => ({ value: i.key, label: i.name }))} />
        <FilterTabs<Syntax>
          label="CI file"
          value={syntax}
          onChange={setSyntax}
          options={[
            { value: "gitlab", label: ".gitlab-ci.yml" },
            { value: "workflows", label: ".forgust/workflows/code-nav.yml" },
          ]}
        />
        <pre className="markdown" style={{ margin: 0 }}>
          <code>{text}</code>
        </pre>
        <span className="small muted">An index goes with its job's artifacts: kept 30 days here.</span>
        <div className="modal-actions">
          <button type="button" className="btn" onClick={() => copy(text)}>
            <CopyLabel copied={copied} />
          </button>
          <button type="button" className="btn primary" onClick={onClose}>
            Done
          </button>
        </div>
      </div>
    </FormDialog>
  );
}
