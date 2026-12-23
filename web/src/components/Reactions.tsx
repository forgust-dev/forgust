import { queryOptions, useQuery, useQueryClient } from "../api/query";
import { Popover } from "@base-ui/react/popover";
import { useTranslation } from "react-i18next";
import { SmilePlus } from "lucide-react";
import { api, type S } from "../api/client";
import { useSession } from "../session";
import { useToast } from "../shell/toast";

export const EMOJI: Record<string, string> = {
  thumbsup: "👍",
  thumbsdown: "👎",
  laughing: "😄",
  tada: "🎉",
  confused: "😕",
  heart: "❤️",
  rocket: "🚀",
  eyes: "👀",
};

/**
 * Reactions of a merge request or issue and of all its comments, one request per
 * page (every bar on it shares the query).
 * `base`: `/projects/<id>/issues/<iid>` or `/projects/<id>/merge_requests/<iid>`.
 */
export const reactionsOf = (base: string) => queryOptions({ queryKey: ["reactions", base], queryFn: () => api.get<S["Reactions"]>(`${base}/reactions`) });
export const useReactions = (base: string) => useQuery(reactionsOf(base));

/** The reactions on one thing, and a picker to add one (signed-in people). */
export function ReactionBar({ base, noteId }: { base: string; noteId?: number }) {
  const { t } = useTranslation();
  const { user } = useSession();
  const qc = useQueryClient();
  const toast = useToast();
  const q = useReactions(base);
  const list = (noteId == null ? q.data?.target : q.data?.notes[String(noteId)]) ?? [];
  const toggle = async (name: string) => {
    try {
      await api.post(`${base}/reactions`, { name, note_id: noteId });
      qc.invalidateQueries({ queryKey: ["reactions", base] });
    } catch (e) {
      toast.error(e);
    }
  };
  if (!user && list.length === 0) return null;
  return (
    <div className="reactions" role="group" aria-label={t("reactions.title")}>
      {list.map((r) => {
        const more = r.count - r.users.length;
        const who = r.users.join(", ");
        return (
          <button
            key={r.name}
            type="button"
            className={`reaction ${r.me ? "mine" : ""}`}
            aria-pressed={r.me}
            aria-label={`${r.name}: ${r.count}`}
            title={more > 0 ? t("reactions.who_more", { who, count: more, name: r.name }) : t("reactions.who", { who, name: r.name })}
            disabled={!user}
            onClick={() => toggle(r.name)}
          >
            <span aria-hidden="true">{EMOJI[r.name]}</span> {r.count}
          </button>
        );
      })}
      {user && (
        <Popover.Root>
          <Popover.Trigger className="reaction add" aria-label={t("reactions.add")} title={t("reactions.add")}>
            <SmilePlus size={14} />
          </Popover.Trigger>
          <Popover.Portal>
            <Popover.Positioner className="positioner" sideOffset={4} align="start">
              <Popover.Popup className="popover reaction-picker">
                {Object.entries(EMOJI).map(([name, e]) => (
                  <Popover.Close key={name} aria-label={name} title={`:${name}:`} onClick={() => toggle(name)}>
                    {e}
                  </Popover.Close>
                ))}
              </Popover.Popup>
            </Popover.Positioner>
          </Popover.Portal>
        </Popover.Root>
      )}
    </div>
  );
}
