import { useTranslation } from "react-i18next";

/** A finding's severity, as a state: the same pill on the Security page and in the Smart View
 *  (styles `.sev`, `.sev-<severity>`). */
export function SeverityBadge({ severity }: { severity: string }) {
  const { t } = useTranslation();
  return <span className={`sev sev-${severity}`}>{t(`severity.${severity as "high"}`, { defaultValue: severity[0].toUpperCase() + severity.slice(1) })}</span>;
}
