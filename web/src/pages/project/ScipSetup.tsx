import { useState } from "react";
import { Trans, useTranslation } from "react-i18next";
import { FormDialog } from "../../components/FormDialog";
import { Commands, FilterTabs } from "../../components/ui";
import type { Ctx } from "./Project";

/**
 * How to make code navigation exact: a CI job that uploads a SCIP index of the code
 * (`artifacts:reports:scip`), one per indexer, as a workflow of `.forgust/workflows`.
 */

type Indexer = { key: string; name: string; languages: string[]; image: string; steps: string[] };

const INDEXERS: Indexer[] = [
  // not words: languages and commands
  { key: "rust", name: "Rust", languages: ["Rust"], image: "rust:1.92", steps: ["rustup component add rust-analyzer", "rust-analyzer scip ."] },
  // without a tsconfig.json (plain JavaScript), add --infer-tsconfig
  { key: "typescript", name: "TypeScript, JavaScript", languages: ["TypeScript", "TSX", "JavaScript"], image: "node:22", steps: ["npm ci", "npx -y @sourcegraph/scip-typescript index"] }, // not words: the same
  {
    key: "python",
    name: "Python", // not words: the same
    languages: ["Python"],
    image: "python:3.12",
    steps: [
      "apt-get update -q && apt-get install -yq nodejs npm", // not words: the same
      "if [ -f requirements.txt ]; then pip install -q -r requirements.txt; fi",
      "npx -y @sourcegraph/scip-python index . --project-name {project}",
    ],
  },
  { key: "java", name: "Java, Kotlin, Scala", languages: ["Java", "Kotlin", "Scala"], image: "sourcegraph/scip-java:latest", steps: ["scip-java index"] }, // not words: the same
  { key: "go", name: "Go", languages: ["Go"], image: "golang:1.23", steps: ["go install github.com/sourcegraph/scip-go/cmd/scip-go@latest", "scip-go"] },
];

/** The workflow, `.forgust/workflows/code-nav.yml`. */
function snippet(ix: Indexer, project: string): string {
  return [
    "name: code-nav", // not words: a workflow
    "on:",
    "  push:",
    "  merge_request:",
    "jobs:",
    "  scip:",
    `    image: ${ix.image}`,
    "    steps:",
    ...ix.steps.map((s) => `      - run: ${s.replace("{project}", project)}`),
    "    artifacts:",
    "      expire-in: 30 days",
    "      reports:",
    "        scip: index.scip", // not words: a workflow
  ].join("\n");
}

/** The indexer for a language (code search's name of it), if there is one. */
export const indexerFor = (language?: string | null) => INDEXERS.find((ix) => language && ix.languages.includes(language));

export function ScipSetup({ ctx, language, onClose }: { ctx: Ctx; language: string | null; onClose: () => void }) {
  const { t } = useTranslation("smartView");
  const [key, setKey] = useState(indexerFor(language)?.key ?? INDEXERS[0].key);
  const ix = INDEXERS.find((i) => i.key === key) ?? INDEXERS[0];
  return (
    <FormDialog open onClose={onClose} title={t("scip.title")}>
      <div className="stack" style={{ gap: 8 }}>
        <span className="small">
          {t("scip.why")}
        </span>
        <FilterTabs label={t("scip.language")} value={key} onChange={setKey} options={INDEXERS.map((i) => ({ value: i.key, label: i.name }))} />
        <span className="small">
          <Trans t={t} i18nKey="scip.in_file" components={{ code: <code /> }} />
        </span>
        <Commands text={snippet(ix, ctx.p.path)} />
        <span className="small muted">{t("scip.kept")}</span>
        <div className="modal-actions">
          <button type="button" className="btn primary" onClick={onClose}>
            {t("scip.done")}
          </button>
        </div>
      </div>
    </FormDialog>
  );
}
