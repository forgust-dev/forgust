import { useState, type ReactNode } from "react";
import { Link, useNavigate, useSearchParams } from "react-router-dom";
import { Trans, useTranslation } from "react-i18next";
import { useQuery } from "@tanstack/react-query";
import { ChevronDown } from "lucide-react";
import { api, enc, type S } from "../api/client";
import { useSession } from "../session";
import { AS_TYPED, Field, FieldGroup } from "../components/ui";
import { Select } from "../components/controls";
import { Choice, CreatePage, VisibilityChoice } from "../components/Create";
import { useGroups } from "../prefetch";

/** A path from a name: "Café du coin" → "cafe-du-coin". */
const slug = (s: string) =>
  s
    .normalize("NFD")
    .replace(/\p{M}/gu, "")
    .toLowerCase()
    .replace(/[^a-z0-9_.]+/g, "-")
    .replace(/^[-.]+|[-.]+$/g, "");

/** A name, and the path that follows it until another is written. */
function useNameAndPath() {
  const [name, setName] = useState("");
  const [written, setPath] = useState<string>();
  return { name, setName, path: written ?? slug(name), setPath };
}

/** What a project and an organization both start with: a name, the address it gives (`under`, what
 *  comes before the path in it) and a line about it. */
function Written({ of, under, description, setDescription, placeholder }: { of: ReturnType<typeof useNameAndPath>; under: ReactNode; description: string; setDescription: (d: string) => void; placeholder: string }) {
  const { t } = useTranslation(["dashboard", "common"]);
  return (
    <>
      <Field label={t("create.name")}>
        <input className="create-name" autoFocus value={of.name} onChange={(e) => of.setName(e.target.value)} placeholder={placeholder} />
      </Field>
      <FieldGroup label={t("create.address")}>
        <div className="create-address">
          {under}
          <input aria-label={t("create.path")} value={of.path} {...AS_TYPED} onChange={(e) => of.setPath(e.target.value)} />
        </div>
      </FieldGroup>
      <Field label={t("common:create.description")}>
        <input value={description} onChange={(e) => setDescription(e.target.value)} placeholder={t("create.optional")} />
      </Field>
    </>
  );
}

/** An organization, or a subgroup of `?parent=`. */
export function NewGroup() {
  const { t } = useTranslation(["dashboard", "nav"]);
  const nav = useNavigate();
  const [params] = useSearchParams();
  const parentId = params.get("parent");
  const parent = useQuery({ queryKey: ["group", Number(parentId)], queryFn: () => api.get<S["GroupDetail"]>(`/groups/${parentId}`), enabled: !!parentId });
  const of = useNameAndPath();
  const [visibility, setVisibility] = useState("private");
  const [description, setDescription] = useState("");
  const create = async () => {
    const g = await api.post<S["GroupDto"]>("/groups", { name: of.name, path: of.path, visibility, description, parent_id: parentId ? Number(parentId) : null });
    nav(`/${g.full_path}`);
  };
  return (
    <div className="page">
      <CreatePage
        title={t(parentId ? "nav:new.subgroup" : "nav:new.organization")}
        sub={!parentId ? t("create.organization_sub") : parent.data ? t("create.subgroup_sub", { group: parent.data.full_path }) : t("create.subgroup_sub_loading")}
        action={t(parentId ? "create.subgroup" : "create.organization")}
        ready={!!of.name.trim()}
        submit={create}
        back={parent.data ? `/${parent.data.full_path}` : "/dashboard/groups"}
        side={<VisibilityChoice value={visibility} onChange={setVisibility} />}
      >
        {/* the address it gets: under its parent, or (an organization) at the site's root, named */}
        <Written
          of={of}
          under={
            <span className="create-under">
              <span className="ellipsis">{parentId ? parent.data?.full_path : window.location.host}</span>/
            </span>
          }
          description={description}
          setDescription={setDescription}
          placeholder={parentId ? "Backend" : "Acme"} // not words: an example
        />
      </CreatePage>
    </div>
  );
}

const GIT = "Git"; // not words: a name

/** How the repository is kept: as almost every one is, the choices under it once asked for. */
function GitChoices({ refFormat, setRefFormat, objectFormat, setObjectFormat }: { refFormat: string; setRefFormat: (f: string) => void; objectFormat: string; setObjectFormat: (f: string) => void }) {
  const { t } = useTranslation("dashboard");
  const [open, setOpen] = useState(false);
  return (
    <>
      {/* its name, the same in every language */}
      <Choice label={GIT}>
        <button type="button" className="link-btn small create-more" aria-expanded={open} onClick={() => setOpen(!open)}>
          {t(refFormat === "files" ? "create.standard_storage" : "create.reftable_storage", { hash: objectFormat === "sha1" ? "SHA-1" : "SHA-256" })} <ChevronDown size={13} />
        </button>
      </Choice>
      {open && (
        <>
          <Choice label={t("create.ref_storage")} hint={t("create.ref_storage_hint")}>
            <Select
              label={t("create.ref_storage")}
              value={refFormat}
              onChange={setRefFormat}
              options={[
                { value: "files", label: "files", hint: t("create.default") }, // not words: a format
                { value: "reftable", label: "reftable" }, // not words: a format
              ]}
            />
          </Choice>
          <Choice
            label={t("create.object_format")}
            hint={<Trans t={t} i18nKey="create.object_format_hint" components={{ nowrap: <span className="nowrap" /> }} />}
          >
            <Select
              label={t("create.object_format")}
              value={objectFormat}
              onChange={setObjectFormat}
              options={[
                { value: "sha1", label: "SHA-1", hint: t("create.default") }, // not words: a format
                { value: "sha256", label: "SHA-256" }, // not words: a format
              ]}
            />
          </Choice>
        </>
      )}
    </>
  );
}

/** A project: yours, an organization's, or in the group of `?namespace=`. */
export function NewProject() {
  const { t } = useTranslation(["dashboard", "nav"]);
  const nav = useNavigate();
  const { user } = useSession();
  const [params] = useSearchParams();
  const groups = useGroups();
  const preset = params.get("namespace");
  const presetNs = useQuery({ queryKey: ["group", preset], queryFn: () => api.get<S["GroupDetail"]>(`/groups/${enc(preset!)}`), enabled: !!preset });
  const [chosen, setChosen] = useState<string>();
  const of = useNameAndPath();
  const [visibility, setVisibility] = useState("private");
  const [description, setDescription] = useState("");
  const [refFormat, setRefFormat] = useState("files");
  const [objectFormat, setObjectFormat] = useState("sha1");

  const owners: { value: string; label: string }[] = [];
  if (user?.namespace_id) owners.push({ value: String(user.namespace_id), label: t("create.you", { name: user.username }) });
  for (const g of [presetNs.data, ...(groups.data ?? [])]) if (g && !owners.some((o) => o.value === String(g.id))) owners.push({ value: String(g.id), label: g.full_path });
  // until one is chosen: the group it was opened from (none while that one loads), else the first
  const owner = chosen ?? (presetNs.data ? String(presetNs.data.id) : presetNs.isLoading ? undefined : owners[0]?.value) ?? "";

  const create = async () => {
    const p = await api.post<S["ProjectDto"]>("/projects", { namespace_id: Number(owner), name: of.name, path: of.path, visibility, description, ref_format: refFormat, object_format: objectFormat });
    nav(`/${p.full_path}`);
  };
  return (
    <div className="page">
      <CreatePage
        title={t("nav:new.project")}
        sub={<Trans t={t} i18nKey="create.project_sub" components={{ a: <Link to="/import" /> }} />}
        action={t("create.project")}
        ready={!!of.name.trim() && !!owner}
        submit={create}
        back={preset ? `/${preset}` : "/dashboard/projects"}
        side={
          <>
            <VisibilityChoice value={visibility} onChange={setVisibility} />
            <GitChoices refFormat={refFormat} setRefFormat={setRefFormat} objectFormat={objectFormat} setObjectFormat={setObjectFormat} />
          </>
        }
      >
        <Written
          of={of}
          under={
            <>
              <Select label={t("create.owner")} value={owner} onChange={setChosen} options={owners} />
              <span className="faint">/</span>
            </>
          }
          description={description}
          setDescription={setDescription}
          placeholder="Marketplace" // not words: an example
        />
      </CreatePage>
    </div>
  );
}
