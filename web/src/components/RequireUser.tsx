import type { ReactElement } from "react";
import { Navigate, useLocation } from "react-router-dom";
import { useSession } from "../session";
import { Spinner } from "./ui";

/** A page for the signed-in: someone signed out signs in first, then comes back to it. */
export function RequireUser({ children }: { children: ReactElement }) {
  const { user, loading } = useSession();
  const loc = useLocation();
  if (loading) return <Spinner page />;
  if (!user) return <Navigate to={`/login?next=${encodeURIComponent(loc.pathname + loc.search)}`} replace />;
  return children;
}
