import { Building2, Globe, Lock } from "lucide-react";
import { useTranslation } from "react-i18next";
import { Badge } from "./ui";

const ICON = { private: Lock, internal: Building2, public: Globe };
const known = (v: string | undefined): v is keyof typeof ICON => !!v && v in ICON;
/** The admin API and the search count visibility as GitLab does. */
const LEVEL: Record<number, string> = { 0: "private", 10: "internal", 20: "public" };
/** `private`, `internal` or `public` (`visibility.<it>` in the catalogs). */
export const visibilityOf = (v: number | string | undefined) => {
  const is = typeof v === "number" ? LEVEL[v] : v;
  return known(is) ? is : null;
};

/** Who can see a project or a group: an attribute, a badge with its icon and its word (a page's head, a table). */
export function VisibilityBadge({ v }: { v: number | string }) {
  const { t } = useTranslation();
  const is = visibilityOf(v);
  if (!is) return <Badge>{v}</Badge>;
  const Icon = ICON[is];
  return (
    <Badge>
      <Icon size={11} aria-hidden /> {t(`visibility.${is}`)}
    </Badge>
  );
}

/** The same icon and word, quieter, without the outline: after a name in a list of projects or groups, at a card's foot. */
export function Visibility({ v }: { v: number | string }) {
  const { t } = useTranslation();
  const is = visibilityOf(v);
  if (!is) return null;
  const Icon = ICON[is];
  return (
    <span className="vis">
      <Icon size={12} aria-hidden /> {t(`visibility.${is}`)}
    </span>
  );
}
