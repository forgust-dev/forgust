import { useEffect, useRef, useState } from "react";
import { Container, GitCommitHorizontal, Package, ShipWheel, Tag } from "lucide-react";
import { Link } from "react-router-dom";
import { useTranslation } from "react-i18next";
import { enc, type S } from "../api/client";

/** What a project's registries hold, each its own pages: container images (and what goes with them: build
 *  caches, signatures), Helm charts, Python packages. */
export type RegistryPart = S["RegistryPart"];
/** What the container registry itself holds. */
export type ImagePart = Exclude<RegistryPart, "python">;

/** The section of a project each is at. */
export const REGISTRY_AT = { containers: "container_registry", helm: "helm_charts", python: "python_packages" } as const satisfies Record<RegistryPart, string>;

/** Where something pushed is listed. */
export const partOf = (kind: S["ManifestKind"]): ImagePart => (kind === "chart" ? "helm" : "containers");

/** One of a project's registries, an image, a chart or a package in it, one of its tags or versions. */
export const registryLink = (web: string, part: RegistryPart, repo?: number, tag?: string) =>
  `${web}/-/${REGISTRY_AT[part]}${repo ? `/${repo}` : ""}${tag ? `/${enc(tag)}` : ""}`;

/** The command that takes it: a chart's version is its tag, where a "_" stands for a "+" (Helm's own rule). */
export const takeCommand = (part: ImagePart, location: string, tag: string) =>
  part === "helm"
    ? `helm install ${location.split("/").at(-1)} oci://${location} --version ${tag.replaceAll("_", "+")}` // not words: a command
    : `docker pull ${location}:${tag}`; // not words: a command

/** What was pushed, by its picture: a chart's is the menu's for Helm, a build cache or a signature is a parcel. */
export function KindIcon({ kind, size }: { kind: S["ManifestKind"]; size: number }) {
  const Icon = kind === "image" ? Container : kind === "chart" ? ShipWheel : Package;
  return <Icon size={size} />;
}

/** What an image runs on, as a row says it: whole when it is one platform, else what tells them apart,
 *  three at most and then how many more. */
export function platformsText(platforms: string[]) {
  if (platforms.length < 2) return platforms.join("");
  const more = platforms.length - 3;
  return platforms.slice(0, 3).map((p) => p.replace(/^linux\//, "")).join(", ") + (more > 0 ? ` +${more}` : "");
}

/** The tag to take an image by: its most precise name, its commit's sha when it has none. */
export const takenBy = (image: { names: string[]; shas: string[] }) => image.names[0] ?? image.shas[0];

/** What a tag says: a name (`1.3.0`), or its commit's sha (`e37a083f`), by the server's rule. */
export function TagIcon({ sha, size }: { sha?: boolean; size: number }) {
  const Icon = sha ? GitCommitHorizontal : Tag;
  return <Icon size={size} />;
}

/** A tag, leading to its page. */
export function TagChip({ to, name, sha, small }: { to: string; name: string; sha?: boolean; small?: boolean }) {
  return (
    <Link className={small ? "ref-chip small registry-tag" : "ref-chip registry-tag"} to={to}>
      <TagIcon sha={sha} size={small ? 11 : 12} />
      <span className="ellipsis">{name}</span>
    </Link>
  );
}

/** The most tags a row names before how many more. */
const CHIPS = 5;

/** Those a row names first: as they come, `latest` among them, which one looks for. */
function first(tags: string[]) {
  const at = tags.indexOf("latest");
  return at < CHIPS ? tags : [...tags.slice(0, CHIPS - 1), "latest", ...tags.slice(CHIPS - 1).filter((name) => name !== "latest")];
}

/** The names of one image, or its shas: five, then how many more, which shows them in place. */
export function TagChips({ to, tags, sha, count = tags.length }: { to: (tag: string) => string; tags: string[]; sha?: boolean; count?: number }) {
  const { t } = useTranslation();
  const [all, setAll] = useState(false);
  const box = useRef<HTMLDivElement>(null);
  // the button is gone with the tags it brings: the keyboard goes on from the first of them
  useEffect(() => {
    if (all) box.current?.querySelectorAll("a")[CHIPS]?.focus();
  }, [all]);
  const shown = all ? first(tags) : first(tags).slice(0, CHIPS);
  const more = count - shown.length;
  if (tags.length === 0) return null;
  return (
    <div className="registry-tags" ref={box}>
      {shown.map((name) => (
        <TagChip key={name} to={to(name)} name={name} sha={sha} small />
      ))}
      {more > 0 &&
        (all ? (
          <span className="more-count">+{more}</span>
        ) : (
          <button type="button" className="pill" aria-label={t("tags.more", { count: more })} onClick={() => setAll(true)}>
            +{more}
          </button>
        ))}
    </div>
  );
}
