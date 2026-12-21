import { useState, type ReactNode } from "react";
import { Link, useNavigate, useSearchParams } from "react-router-dom";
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
  return (
    <>
      <Field label="Name">
        <input className="create-name" autoFocus value={of.name} onChange={(e) => of.setName(e.target.value)} placeholder={placeholder} />
      </Field>
      <FieldGroup label="Address">
        <div className="create-address">
          {under}
          <input aria-label="Path" value={of.path} {...AS_TYPED} onChange={(e) => of.setPath(e.target.value)} />
        </div>
      </FieldGroup>
      <Field label="Description">
        <input value={description} onChange={(e) => setDescription(e.target.value)} placeholder="Optional" />
      </Field>
    </>
  );
}

/** An organization, or a subgroup of `?parent=`. */
export function NewGroup() {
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
        title={parentId ? "New subgroup" : "New organization"}
        sub={
          parentId
            ? `A folder inside ${parent.data?.full_path ?? "the group"}: its members, CI variables and runners are inherited.`
            : "It holds projects and subgroups, and its rules apply to everything inside."
        }
        action={parentId ? "Create subgroup" : "Create organization"}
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
          placeholder={parentId ? "Backend" : "Acme"}
        />
      </CreatePage>
    </div>
  );
}

/** How the repository is kept: as almost every one is, the choices under it once asked for. */
function GitChoices({ refFormat, setRefFormat, objectFormat, setObjectFormat }: { refFormat: string; setRefFormat: (f: string) => void; objectFormat: string; setObjectFormat: (f: string) => void }) {
  const [open, setOpen] = useState(false);
  return (
    <>
      <Choice label="Git">
        <button type="button" className="link-btn small create-more" aria-expanded={open} onClick={() => setOpen(!open)}>
          {refFormat === "files" ? "Standard storage" : "Reftable storage"}, {objectFormat === "sha1" ? "SHA-1" : "SHA-256"} <ChevronDown size={13} />
        </button>
      </Choice>
      {open && (
        <>
          <Choice label="Ref storage" hint="Reftable suits a repository with very many branches and tags; files is the fastest to browse.">
            <Select
              label="Ref storage"
              value={refFormat}
              onChange={setRefFormat}
              options={[
                { value: "files", label: "files", hint: "Default" },
                { value: "reftable", label: "reftable" },
              ]}
            />
          </Choice>
          <Choice
            label="Object format"
            hint={
              <>
                Permanent. A <span className="nowrap">SHA-256</span> project can't be mirrored to or from a <span className="nowrap">SHA-1</span> repository, such as any on GitHub.
              </>
            }
          >
            <Select
              label="Object format"
              value={objectFormat}
              onChange={setObjectFormat}
              options={[
                { value: "sha1", label: "SHA-1", hint: "Default" },
                { value: "sha256", label: "SHA-256" },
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
  if (user?.namespace_id) owners.push({ value: String(user.namespace_id), label: `${user.username} (you)` });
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
        title="New project"
        sub={
          <>
            A Git repository with its merge requests, pipelines and members. Moving from GitLab, GitHub, Gitea or Forgejo? <Link to="/import">Import projects</Link> instead.
          </>
        }
        action="Create project"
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
              <Select label="Owner" value={owner} onChange={setChosen} options={owners} />
              <span className="faint">/</span>
            </>
          }
          description={description}
          setDescription={setDescription}
          placeholder="Marketplace"
        />
      </CreatePage>
    </div>
  );
}
