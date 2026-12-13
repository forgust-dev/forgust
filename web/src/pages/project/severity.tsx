/** A finding's severity, as a state: the same pill on the Security page and in the Smart View
 *  (styles `.sev`, `.sev-<severity>`). */
export function SeverityBadge({ severity }: { severity: string }) {
  return <span className={`sev sev-${severity}`}>{severity[0].toUpperCase() + severity.slice(1)}</span>;
}
