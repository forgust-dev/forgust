import { useEffect, useRef } from "react";
import { useTranslation } from "react-i18next";
import { queryOptions, useQuery } from "../api/query";
import { api, type S } from "../api/client";
import { Select } from "./controls";
import { useConfirm } from "../shell/dialog";

type Kind = "merge_request" | "issue";

export const templatesOf = (projectId: number, kind: Kind) =>
  queryOptions({
    queryKey: ["templates", projectId, kind],
    queryFn: () => api.get<S["DescriptionTemplate"][]>(`/projects/${projectId}/templates/${kind}`),
    staleTime: 60_000,
  });
export const useTemplates = (projectId: number, kind: Kind) => useQuery(templatesOf(projectId, kind));

/** The one that fills an empty description by itself. */
export const defaultOf = (list?: S["DescriptionTemplate"][]) => list?.find((t) => t.name.toLowerCase() === "default")?.content ?? "";
/** A description started from a template; `ends`: the line it ends with, whichever it is ("Closes #12"). */
export const startedFrom = (content: string, ends?: string) => (ends ? [content.trimEnd(), ends].filter(Boolean).join("\n\n") : content);

/**
 * Description templates from the repository: "Default" fills an empty
 * description by itself; the others are picked from a list.
 */
export function TemplatePicker({ projectId, kind, description, setDescription, ends }: { projectId: number; kind: Kind; description: string; setDescription: (d: string) => void; ends?: string }) {
  const { t } = useTranslation();
  const q = useTemplates(projectId, kind);
  const confirm = useConfirm();
  const list = q.data ?? [];
  const filled = useRef(false);
  useEffect(() => {
    if (filled.current || !q.data) return;
    filled.current = true;
    const def = defaultOf(q.data);
    if (def && !description.trim()) setDescription(startedFrom(def, ends));
  }, [q.data]);
  if (list.length === 0) return null;
  const current = list.find((t) => startedFrom(t.content, ends) === description)?.name ?? "";
  return (
    <Select
      label={t("template.label")}
      value={current}
      onChange={async (name) => {
        const next = startedFrom(list.find((x) => x.name === name)?.content ?? "", ends);
        // what you wrote yourself (not another template) is asked about first
        const yours = description.trim() && ![next, startedFrom("", ends), ...list.map((x) => startedFrom(x.content, ends))].includes(description);
        if (yours && !(await confirm({ title: t("template.replace_title"), body: t("template.replace_body"), action: t("template.replace"), danger: true }))) return;
        setDescription(next);
      }}
      options={[{ value: "", label: t("template.none") }, ...list.map((x) => ({ value: x.name, label: x.name }))]}
    />
  );
}
