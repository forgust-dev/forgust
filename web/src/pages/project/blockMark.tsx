import type { CSSProperties } from "react";
import { Link } from "react-router-dom";
import i18next from "i18next";
import { useTranslation } from "react-i18next";
import {
  AppWindow,
  BookOpen,
  Box,
  CodeXml,
  Coffee,
  Container,
  Database,
  DatabaseZap,
  Gem,
  HardDrive,
  Library,
  ListEnd,
  Mail,
  Search,
  Server,
  SquareTerminal,
  Table2,
  Workflow,
  type LucideIcon,
} from "lucide-react";
import type { S } from "../../api/client";
import { Avatar } from "../../components/ui";
import { chunk, useChunk } from "../../lazy";
import { blockTitle, experts } from "./blocks";
import type { Brand } from "./logos";

// What a block of the Smart View looks like, there and on the pages that name one (a merge
// request's, a file's): its mark, its kind in words, the faces of who knows it. The logos are a
// chunk of their own (24 kB): a page that shows some asks for them with its data (`preloadLogos`).

type Block = S["MapBlock"];

// read as it is said, in the language chosen then: what shows it calls `useTranslation`
const say = i18next.getFixedT(null, "blocks");

/** Each kind of block's colour. */
const KIND_COLOR: Record<S["MapKind"], string> = {
  rust: "#c0581f",
  node: "#4f9a3a",
  python: "#3d7ab8",
  go: "#1a9bb5",
  code: "#6b7a86",
  migrations: "#8a5cd0",
  docker: "#2f6fe0",
  service: "#6b7a86",
  helm: "#3a4bb0",
  kubernetes: "#326ce5",
  ansible: "#c43c3c",
  terraform: "#7b4fba",
  pulumi: "#9b3c94",
  ci: "#b8901a",
  docs: "#8a8178",
  other: "#8a8178",
};

/** A kind of block, in words. */
export const kindWord = (kind: S["MapKind"]) => say(`kind.${kind}`);
/** What a block does, in a word. */
export const roleWord = (role: S["MapRole"]) => say(`role.${role}`);

/** What a block is, as its card says it: its kind, or what its manifest makes it (a role, a
 *  collection of roles); of code no manifest tells, its language. */
export function kindName(b: Block): string {
  if (b.kind === "code") return b.language ?? kindWord("code");
  if (b.kind === "ansible") {
    if (b.manifests.some((m) => /(^|\/)galaxy\.yml$/.test(m.path))) return say("kind.ansible_collection");
    if (b.roots.some((r) => /(^|\/)roles\/[^/]+$/.test(r.path))) return say("kind.ansible_role");
  }
  return kindWord(b.kind);
}

/** Its kind's colour; of code no manifest tells, its language's. */
export const kindColor = (b: Block) => (b.language && b.languages.find((l) => l.name === b.language)?.color) || KIND_COLOR[b.kind];

/** The same with its role: `Service · cache`. */
export const kindAndRole = (b: Block) => `${kindName(b)}${b.role ? ` · ${roleWord(b.role)}` : ""}`;

/** What a block was before a merge request made it something else: of another kind, else of another
 *  role; none when it had no role. */
export const kindBefore = (x: S["BlockChange"]): string | undefined => (x.block.kind !== x.kind_before ? kindWord(x.kind_before) : x.role_before ? roleWord(x.role_before) : undefined);

/** A service whose image has no logo here: what it does. */
const ROLE_ICON: Record<S["MapRole"], LucideIcon> = {
  web: AppWindow,
  api: Server,
  cli: SquareTerminal,
  library: Library,
  database: Database,
  cache: DatabaseZap,
  queue: ListEnd,
  search: Search,
  storage: HardDrive,
  mail: Mail,
};
/** The logo of a service's image, by the image's name: without its registry, owner, tag or digest. */
const IMAGE_LOGO = new Map<string, Brand>([
  ["postgres", "postgresql"],
  ["postgresql", "postgresql"],
  ["mysql", "mysql"],
  ["mariadb", "mariadb"],
  ["mongo", "mongodb"],
  ["mongodb", "mongodb"],
  ["redis", "redis"],
  ["redis-stack", "redis"],
  ["redis-stack-server", "redis"],
  ["clickhouse", "clickhouse"],
  ["clickhouse-server", "clickhouse"],
  ["rabbitmq", "rabbitmq"],
  ["kafka", "kafka"],
  ["cp-kafka", "kafka"],
  ["nats", "nats"],
  ["elasticsearch", "elasticsearch"],
  ["opensearch", "opensearch"],
  ["meilisearch", "meilisearch"],
  ["minio", "minio"],
  ["nginx", "nginx"],
  ["nginx-unprivileged", "nginx"],
  ["traefik", "traefik"],
  ["caddy", "caddy"],
  ["gitlab-runner", "gitlab"],
  ["gitlab-ce", "gitlab"],
  ["gitlab-ee", "gitlab"],
  ["grafana", "grafana"],
  ["prometheus", "prometheus"],
  ["node", "node"],
  ["python", "python"],
  ["golang", "go"],
  ["rust", "rust"],
]);

/** The logo of a language, where no manifest tells more of its code than that. */
const LANGUAGE_LOGO = new Map<string, Brand>(
  Object.entries<Brand>({
    JavaScript: "javascript",
    TypeScript: "typescript",
    Python: "python",
    Go: "go",
    Rust: "rust",
    Kotlin: "kotlin",
    Scala: "scala",
    C: "c",
    "C++": "cpp",
    "C#": "dotnet",
    "F#": "dotnet",
    "Visual Basic .NET": "dotnet",
    Swift: "swift",
    Dart: "dart",
    Elixir: "elixir",
    Erlang: "erlang",
    Haskell: "haskell",
    Julia: "julia",
    Clojure: "clojure",
    Perl: "perl",
    HTML: "html",
  }),
);
/** One without a logo here, and an icon that says it. */
const LANGUAGE_ICON = new Map<string, LucideIcon>(
  Object.entries<LucideIcon>({
    Java: Coffee,
    Ruby: Gem,
    Shell: SquareTerminal,
    PowerShell: SquareTerminal,
  }),
);

/** What stands for a block: its technology's logo when it is known for sure (a crate's, an image's,
 *  a service running a known image, a language), else an icon of what it is. */
function mark(b: Block): { brand: Brand } | { icon: LucideIcon } {
  switch (b.kind) {
    case "rust":
    case "python":
    case "go":
    case "docker":
    case "helm":
    case "kubernetes":
    case "ansible":
    case "terraform":
    case "pulumi":
      return { brand: b.kind };
    case "node": {
      const code = b.languages[0]?.name;
      return { brand: code === "TypeScript" ? "typescript" : code === "JavaScript" ? "javascript" : "npm" };
    }
    case "code": {
      const code = b.language ?? "";
      const brand = LANGUAGE_LOGO.get(code);
      return brand ? { brand } : { icon: LANGUAGE_ICON.get(code) ?? CodeXml };
    }
    case "service": {
      const known = b.image ? IMAGE_LOGO.get(b.image.replace(/@.*$/, "").split("/").pop()!.replace(/:.*$/, "").toLowerCase()) : undefined;
      return known ? { brand: known } : { icon: b.role ? ROLE_ICON[b.role] : Container };
    }
    case "migrations":
      return { icon: Table2 };
    case "ci":
      return { icon: Workflow };
    case "docs":
      return { icon: BookOpen };
    default:
      return { icon: Box };
  }
}

/** Which mark a block has: two crates have the same. */
export function markOf(b: Block): string {
  const m = mark(b);
  return "brand" in m ? m.brand : (m.icon.displayName ?? b.kind);
}

const CODE: ReadonlySet<S["MapKind"]> = new Set<S["MapKind"]>(["rust", "node", "python", "go", "code"]);
/** The project's code (or, without any, all it holds) is several blocks of one technology, as a workspace
 *  of crates: one logo for all of them would tell nothing apart, their names do. */
export function sameLogos(all: S["BlockChoice"][]): boolean {
  const code = all.filter((b) => CODE.has(b.kind));
  const made = (code.length ? code : all).map((b) => (b.language ?? b.kind).toLowerCase());
  return made.length > 1 && new Set(made).size === 1;
}

/** What a block's code is written in (`Go`, `TypeScript`); of one that is no code, its kind. */
export function madeIn(b: Block): string {
  if (b.kind === "rust") return "Rust"; // not words: a language
  if (b.kind === "python") return "Python"; // not words: a language
  if (b.kind === "go") return "Go"; // not words: a language
  const code = b.kind === "node" ? b.languages[0]?.name : undefined;
  return code === "TypeScript" || code === "JavaScript" ? code : kindName(b);
}

/** The images that are a software by themselves: a service that runs one is called by its name. Not a
 *  language's, which runs the project's own code. */
const SOFTWARE: ReadonlySet<Brand> = new Set<Brand>([
  "postgresql", "mysql", "mariadb", "mongodb", "redis", "clickhouse", "rabbitmq", "kafka", "nats", "elasticsearch", "opensearch", "meilisearch", "minio", "nginx", "traefik", "caddy", "grafana", "prometheus",
]);
/** What a service whose image has no logo here is for, when that says it all. */
const FOR = ["database", "cache", "queue", "search", "storage", "mail"] as const;
const forWhat = (role?: S["MapRole"] | null) => {
  const what = FOR.find((r) => r === role);
  return what && say(`for.${what}`);
};

/** What people call blocks named together: a service by the software it runs (`PostgreSQL`), else by
 *  what it is for (`Mail`); by its own name where two would read the same. */
export function useUsualNames(blocks: Block[]): (b: Block) => string {
  useTranslation("blocks"); // forWhat, again as the language changes
  const logos = useChunk(logosCode);
  const usual = (b: Block) => {
    if (b.kind !== "service") return blockTitle(b);
    const m = mark(b);
    const name = "brand" in m ? SOFTWARE.has(m.brand) && logos?.LOGOS[m.brand].title : forWhat(b.role);
    return name || blockTitle(b);
  };
  const names = blocks.map(usual);
  return (b) => (names.filter((n) => n === usual(b)).length > 1 ? blockTitle(b) : usual(b));
}

/** A logo (or a language's colour) too dark for the dark theme's cards, or too pale for the light
 *  theme's: drawn in, or towards, the text's colour (styles.css). By WCAG's relative luminance. */
function tone(hex: string) {
  const [r, g, b] = [1, 3, 5].map((i) => {
    const c = parseInt(hex.slice(i, i + 2), 16) / 255;
    return c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4;
  });
  const lum = 0.2126 * r + 0.7152 * g + 0.0722 * b;
  return lum < 0.05 ? " dark" : lum > 0.5 ? " pale" : "";
}

const logosCode = chunk(() => import("./logos"));
/** Asks for the logos ahead of what shows them; without them (a failed download), icons. */
export const preloadLogos = () => logosCode.preload().catch(() => null);

/** An answer, with the logos when it names some block (`some`): both come in at once. */
export async function withLogos<T>(asked: Promise<T>, some: (answer: T) => unknown): Promise<T> {
  const answer = await asked;
  if (some(answer)) await preloadLogos();
  return answer;
}

/** A block's logo, its name on hover, or the icon of what it is, in its kind's colour (`--k`, else
 *  its own). */
export function BlockMark({ b }: { b: Block }) {
  const m = mark(b);
  const color = kindColor(b);
  const k = { "--k": color } as CSSProperties;
  return "icon" in m ? <m.icon className={`smart-mark${tone(color)}`} style={k} aria-hidden /> : <Logo brand={m.brand} k={k} />;
}

function Logo({ brand, k }: { brand: Brand; k: CSSProperties }) {
  const logos = useChunk(logosCode);
  // on its way: its place is kept; not to be had: a plain block
  if (logos === undefined) return <span className="smart-mark" aria-hidden />;
  if (logos === null) return <Box className="smart-mark" style={k} aria-hidden />;
  const logo = logos.LOGOS[brand];
  return (
    <svg className={`smart-mark logo${tone(logo.hex)}`} viewBox="0 0 24 24" style={{ "--logo": logo.hex } as CSSProperties} aria-hidden>
      <title>{logo.title}</title>
      <path d={logo.path} />
    </svg>
  );
}

/** A block's mark on a tile in its logo's colour: at the head of a card about it. */
export const BlockTile = ({ b }: { b: Block }) => (
  <span className="block-tile">
    <BlockMark b={b} />
  </span>
);

/** What a block's chip (`.block-chip`) holds: its mark and its name. */
export const ChipName = ({ b }: { b: Block }) => (
  <>
    <BlockMark b={b} />
    <span className="block-chip-name">{blockTitle(b)}</span>
  </>
);

/** A block in a sentence or a list: its mark and its name (`name`: what people call it), leading to
 *  it in the Smart View (`to`). */
export function BlockName({ b, to, name = blockTitle(b) }: { b: Block; to?: string; name?: string }) {
  const inside = (
    <>
      <BlockMark b={b} />
      <span>{name}</span>
    </>
  );
  return to ? (
    <Link className="block-name" to={to} title={b.description ?? (name === blockTitle(b) ? undefined : blockTitle(b))}>
      {inside}
    </Link>
  ) : (
    <span className="block-name">{inside}</span>
  );
}

/** The faces of who knows a block, `max` at most, each over the edge of the one before and leading
 *  to its profile (`links`: not inside a link). */
export function BlockFaces({ b, max, links = true }: { b: Block; max: number; links?: boolean }) {
  return <Faces people={experts(b, max)} links={links} />;
}

export function Faces({ people, links = true }: { people: { name: string; username?: string }[]; links?: boolean }) {
  const { t } = useTranslation("blocks");
  if (!people.length) return null;
  return (
    <span className="avatars overlap faces" role="group" aria-label={t("known_by", { people: people.map((p) => p.name).join(", ") })}>
      {people.map((p) => {
        const face = <Avatar name={p.name} username={p.username} title={p.name} />;
        return links && p.username ? (
          <Link key={p.username} to={`/${p.username}`} aria-label={p.name}>
            {face}
          </Link>
        ) : (
          <span key={p.username ?? p.name}>{face}</span>
        );
      })}
    </span>
  );
}
