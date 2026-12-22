import { Building2, Globe, Lock } from "lucide-react";
import { useTranslation } from "react-i18next";
import { Badge } from "./ui";

const LOOK: Record<string, { icon: typeof Lock; key: "private" | "internal" | "public" }> = {
  private: { icon: Lock, key: "private" },
  internal: { icon: Building2, key: "internal" },
  public: { icon: Globe, key: "public" },
};
/** The admin API counts visibility as GitLab does. */
const LEVEL: Record<number, string> = { 0: "private", 10: "internal", 20: "public" };

/** Who can see a project or a group: an attribute, a badge with its icon and its word (a page's head, a table). */
export function VisibilityBadge({ v }: { v: number | string }) {
  const { t } = useTranslation();
  const look = LOOK[typeof v === "number" ? (LEVEL[v] ?? "") : v];
  if (!look) return <Badge>{v}</Badge>;
  return (
    <Badge>
      <look.icon size={11} aria-hidden /> {t(`visibility.${look.key}`)}
    </Badge>
  );
}

/** The same icon and word, quieter, without the outline: after a name in a list of projects or groups, at a card's foot. */
export function Visibility({ v }: { v: string }) {
  const { t } = useTranslation();
  const look = LOOK[v];
  if (!look) return null;
  return (
    <span className="vis">
      <look.icon size={12} aria-hidden /> {t(`visibility.${look.key}`)}
    </span>
  );
}
