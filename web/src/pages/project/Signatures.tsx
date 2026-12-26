import i18next from "i18next";
import { useTranslation } from "react-i18next";
import { queryOptions, useQuery } from "../../api/query";
import { api, byHundreds, type S } from "../../api/client";
import type { Ctx } from "./Project";
import { ShieldAlert, ShieldCheck } from "lucide-react";

/** Signature checks per commit (unsigned commits are absent), for lists. */
export const signaturesQuery = (ctx: Ctx, shas: string[]) =>
  queryOptions({
    queryKey: ["signatures", ctx.p.id, shas.join(",")],
    queryFn: async (): Promise<Record<string, S["Verification"]>> => Object.assign({}, ...(await byHundreds(shas, (some) => api.post<object>(`/projects/${ctx.p.id}/repository/signatures`, { shas: some })))),
    enabled: shas.length > 0 && ctx.p.can_read_code,
    staleTime: 60_000,
    // a mark at the end of a row: its page does not wait for it
    meta: { later: true },
  });

export const useSignatures = (ctx: Ctx, shas: string[]) => useQuery(signaturesQuery(ctx, shas)).data ?? {};

/** What a signature's state means, in a sentence of the language chosen. */
export const signatureText = (v: S["Verification"]) =>
  v.by_forgust ? i18next.t("signature.by_forgust") : i18next.t(`signature.text.${v.verification_status as "verified"}`, { defaultValue: "" });

/** "Verified" / "Unverified" next to a signed commit. */
export function SignatureBadge({ v, className }: { v?: S["Verification"]; className?: string }) {
  const { t } = useTranslation();
  if (!v) return null;
  const ok = v.verification_status === "verified";
  const who = v.signer ? ` ${t("signature.key_of", { name: v.signer })}` : "";
  // signed in, the hover cards show what it means (HoverCards reads `data-signature`
  // and takes the title away); signed out, there are none, and the title says it
  return (
    <span
      className={`state tone-${ok ? "ok" : "warn"} sig-badge${className ? ` ${className}` : ""}`}
      data-signature={JSON.stringify(v)}
      tabIndex={0}
      title={`${t("signature.kind", { type: v.signature_type })} ${signatureText(v)}${who}${v.key_fingerprint ? ` ${v.key_fingerprint}` : ""}`}
    >
      {ok ? <ShieldCheck size={13} aria-hidden /> : <ShieldAlert size={13} aria-hidden />}
      {ok ? t("signature.verified") : t("signature.unverified")}
    </span>
  );
}
