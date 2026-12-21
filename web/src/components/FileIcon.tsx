import type { ComponentType, ReactElement } from "react";
import {
  BookOpen,
  Box,
  Container,
  Database,
  FileArchive,
  FileBraces,
  FileChartColumn,
  FileCode,
  FileCog,
  FileHeadphone,
  FileImage,
  FileKey,
  FileLock,
  FileSpreadsheet,
  FileTerminal,
  FileText,
  FileType,
  FileVideoCamera,
  GitBranch,
  Link2,
  Package,
  Scale,
  type LucideProps,
} from "lucide-react";
import { usePref } from "../shell/theme";

/** The hues a file's icon takes, each a token of styles.css (`--fi-…`), set for both themes. */
type Tone = "red" | "orange" | "yellow" | "green" | "teal" | "blue" | "purple" | "pink" | "grey";
type Look = [ComponentType<LucideProps>, Tone];

/** `names`, space-separated, each with that look. */
function group(table: Record<string, Look>, icon: ComponentType<LucideProps>, tone: Tone, names: string) {
  for (const n of names.split(" ")) table[n] = [icon, tone];
  return table;
}

/** By extension, lower case, without the dot. */
/** The pictures a browser draws (SVG apart: it is text, and diffs as text). */
const IMAGE_EXTS = ["png", "jpg", "jpeg", "gif", "webp", "avif", "bmp", "ico"];
/** A file a browser draws as a picture, by its name. */
export const isImageName = (name: string) => IMAGE_EXTS.includes(name.slice(name.lastIndexOf(".") + 1).toLowerCase());

const BY_EXT: Record<string, Look> = {};
group(BY_EXT, FileCode, "orange", "rs swift zig ml svelte astro html htm xml");
group(BY_EXT, FileCode, "blue", "ts tsx mts cts py c lua css less nix");
group(BY_EXT, FileCode, "yellow", "js jsx mjs cjs");
group(BY_EXT, FileCode, "teal", "go dart elm proto");
group(BY_EXT, FileCode, "red", "java scala rb erl");
group(BY_EXT, FileCode, "purple", "kt kts h hpp php ex exs hs wasm tf");
group(BY_EXT, FileCode, "pink", "cc cpp cxx scss sass graphql gql");
group(BY_EXT, FileCode, "green", "cs vue clj");
group(BY_EXT, FileTerminal, "green", "sh bash zsh fish");
group(BY_EXT, FileTerminal, "blue", "ps1");
group(BY_EXT, FileTerminal, "grey", "bat");
group(BY_EXT, FileBraces, "yellow", "json jsonc json5");
group(BY_EXT, FileCog, "grey", "toml ini cfg conf editorconfig");
group(BY_EXT, FileCog, "purple", "yaml yml");
group(BY_EXT, FileCog, "yellow", "env");
group(BY_EXT, FileText, "blue", "md mdx rst adoc");
group(BY_EXT, FileText, "red", "pdf");
group(BY_EXT, FileSpreadsheet, "green", "csv tsv xlsx ods");
group(BY_EXT, FileChartColumn, "orange", "ipynb");
group(BY_EXT, Database, "pink", "sql");
group(BY_EXT, Database, "blue", "sqlite db");
group(BY_EXT, FileImage, "purple", IMAGE_EXTS.join(" "));
group(BY_EXT, FileImage, "orange", "svg");
group(BY_EXT, FileVideoCamera, "pink", "mp4 webm mov mkv");
group(BY_EXT, FileHeadphone, "pink", "mp3 wav ogg flac");
group(BY_EXT, FileArchive, "yellow", "zip tar gz tgz bz2 xz zst 7z");
group(BY_EXT, FileArchive, "red", "jar");
group(BY_EXT, FileType, "red", "ttf otf woff woff2");
group(BY_EXT, FileKey, "yellow", "pem key crt pub asc");
group(BY_EXT, FileLock, "grey", "lock");

/** By whole name, lower case: what says more than its extension. */
const BY_NAME: Record<string, Look> = {};
group(BY_NAME, Container, "blue", "dockerfile containerfile docker-compose.yml docker-compose.yaml compose.yml compose.yaml");
group(BY_NAME, Container, "grey", ".dockerignore");
group(BY_NAME, FileTerminal, "orange", "makefile justfile");
group(BY_NAME, Package, "orange", "cargo.toml");
group(BY_NAME, Package, "green", "package.json");
group(BY_NAME, Package, "teal", "go.mod build.gradle build.gradle.kts");
group(BY_NAME, Package, "blue", "pyproject.toml");
group(BY_NAME, Package, "red", "gemfile pom.xml");
group(BY_NAME, Package, "purple", "composer.json");
group(BY_NAME, FileLock, "grey", "go.sum package-lock.json pnpm-lock.yaml yarn.lock");
group(BY_NAME, GitBranch, "orange", ".gitignore .gitattributes .gitmodules");

/** By name before its first dot or dash (`LICENSE-MIT`, `README.adoc`). */
const BY_STEM: Record<string, Look> = {};
group(BY_STEM, Scale, "yellow", "license licence copying");
group(BY_STEM, BookOpen, "blue", "readme");

function find(n: string): Look | undefined {
  if (BY_NAME[n]) return BY_NAME[n];
  const stem = BY_STEM[n.split(/[.-]/)[0]];
  if (stem) return stem;
  if (n.startsWith("dockerfile.") || n.endsWith(".dockerfile")) return BY_NAME.dockerfile;
  if (n.startsWith(".env")) return BY_EXT.env;
  const dot = n.lastIndexOf(".");
  return dot >= 0 ? BY_EXT[n.slice(dot + 1)] : undefined;
}

/** Each name's look, found once: a list draws the same rows again and again. */
const looks = new Map<string, Look | undefined>();
function look(name: string): Look | undefined {
  const n = name.slice(name.lastIndexOf("/") + 1).toLowerCase();
  if (!looks.has(n)) looks.set(n, find(n));
  return looks.get(n);
}

/** Whether files show an icon of their type, or all the same one; on by default, per browser. */
export const useFileIcons = () => usePref("code.fileIcons", true);

/** The icon of an entry that is not a plain file, whatever its name. */
const BY_KIND: Record<string, ComponentType<LucideProps>> = { executable: FileCode, symlink: Link2, submodule: Box };

/**
 * A file's icon, by its name (`name` may be a path), in its type's color. A link or a
 * submodule (`kind`) keeps its own; an executable too when its type is not known; `plain`
 * (a file's plain icon by default) for any other unknown type, and for all when typed icons
 * are off (Your settings › Appearance).
 */
export function FileIcon({ name, kind, size, plain }: { name: string; kind?: string; size: number; plain?: ReactElement }) {
  const [on] = useFileIcons();
  const own = kind ? BY_KIND[kind] : undefined;
  const found = on && kind !== "symlink" && kind !== "submodule" ? look(name) : undefined;
  if (found) {
    const [Icon, tone] = found;
    return <Icon size={size} className={`fi fi-${tone}`} style={{ color: `var(--fi-${tone})` }} aria-hidden />;
  }
  if (own) {
    const Own = own;
    return <Own size={size} aria-hidden />;
  }
  return plain ?? <FileText size={size} aria-hidden />;
}
