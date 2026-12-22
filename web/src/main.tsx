import "@fontsource-variable/inter";
import "@fontsource-variable/bricolage-grotesque";
import "@fontsource/jetbrains-mono/400.css";
import "@fontsource/jetbrains-mono/500.css";
import "@fontsource/jetbrains-mono/600.css";
import { StrictMode, Suspense, useEffect, useState } from "react";
import { createRoot } from "react-dom/client";
import { BrowserRouter, Route, createRoutesFromElements, matchRoutes, useLocation, useRoutes } from "react-router-dom";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { chunk } from "./lazy";
import { languageReady, soon, withWords } from "./i18n";
import { PathRoute, pathCode } from "./pages/PathRoute";
import { ApiError, setOnMineChanged, setOnProjectWrite } from "./api/client";
import { prefetchSignIn, refreshMine } from "./prefetch";
import { SessionProvider, useSession, wasSignedIn } from "./session";
import { PageErrorBoundary, Spinner } from "./components/ui";
import { RequireUser } from "./components/RequireUser";
import { ForgotPassword, Login, ResetPassword, Setup, SignUp, VerifyEmail } from "./pages/Auth";
import { Dashboard, ExploreRoute } from "./pages/Dashboard";
import { SearchPage } from "./pages/Search";
import { UnsubscribePage } from "./pages/Unsubscribe";
import { Work } from "./pages/Work";
import { NewGroup, NewProject } from "./pages/New";
import { Shell, ShellFrame } from "./shell/Shell";
import { KeepNav, NavProvider } from "./shell/nav";
import { usePageTop } from "./shell/scroll";
import { TitleProvider } from "./shell/title";
import { PaletteHost } from "./shell/palette";
import { ThemeProvider } from "./shell/theme";
import { ToastProvider } from "./shell/toast";
import { DialogProvider } from "./shell/dialog";
import { UnsavedGuard } from "./components/settings";
// code split per route: each page loads only what it needs
const profile = chunk(withWords(["account", "project", "settings"], () => import("./pages/Profile")));
const oauth = chunk(withWords(["account"], () => import("./pages/OAuthAuthorize")));
const imports = chunk(withWords(["import"], () => import("./pages/Import")));
const admin = chunk(withWords(["account", "admin", "audit", "ci", "settings"], () => import("./pages/Admin")));
const uiKit = chunk(withWords(["account", "ci", "code", "mergeRequests", "milestones", "overview", "smartView"], () => import("./pages/UiKit")));
const runners = chunk(withWords(["ci"], () => import("./pages/RunnerPage")));
const Profile = profile.page((m) => m.Profile);
const OAuthAuthorize = oauth.page((m) => m.OAuthAuthorize);
const ImportPage = imports.page((m) => m.ImportPage);
const ImportDetailPage = imports.page((m) => m.ImportDetailPage);
const Admin = admin.page((m) => m.Admin);
const UiKit = uiKit.page((m) => m.UiKit);
const RunnerPage = runners.page((m) => m.RunnerPage);
import "./styles.css";

const queryClient = new QueryClient({
  defaultOptions: {
    queries: {
      staleTime: 30_000,
      retry: (n, e) => !(e instanceof ApiError && e.status < 500) && n < 2,
      refetchOnWindowFocus: false,
    },
  },
});

setOnMineChanged(() => refreshMine(queryClient));
// what needs attention in a project (its menu's notes, the Overview's For you) after a write to
// it: once per burst
const attentionTimers = new Map<number, number>();
setOnProjectWrite((id) => {
  window.clearTimeout(attentionTimers.get(id));
  attentionTimers.set(
    id,
    window.setTimeout(() => {
      attentionTimers.delete(id);
      void queryClient.invalidateQueries({ queryKey: ["attention", id] });
    }, 300),
  );
});

/** What a route's page needs before it renders on a full load: its code, and for a path what is there. */
type RouteCode = (qc: QueryClient, pathname: string) => Promise<unknown>;
/** A page of the signed-in: someone signed out is sent to sign in, and does not wait for its code. */
const mine = (c: { preload: () => Promise<unknown> }): RouteCode => async () => {
  if (wasSignedIn()) await c.preload();
};

const routes = createRoutesFromElements(
  <>
    <Route path="/login" handle={prefetchSignIn} element={<Login />} />
    <Route path="/setup" element={<Setup />} />
    {/* GitLab's address: "users" is a reserved name, so no account or group hides behind it */}
    <Route path="/users/sign_up" handle={prefetchSignIn} element={<SignUp />} />
    <Route path="/forgot-password" element={<ForgotPassword />} />
    <Route path="/reset-password" element={<ResetPassword />} />
    <Route path="/verify-email" element={<VerifyEmail />} />
    <Route path="/" element={<RequireUser><Work /></RequireUser>} />
    <Route path="/dashboard/projects" element={<RequireUser><Dashboard /></RequireUser>} />
    <Route path="/dashboard/groups" element={<RequireUser><Dashboard tab="groups" /></RequireUser>} />
    <Route path="/explore" element={<ExploreRoute />} />
    <Route path="/search" element={<SearchPage />} />
    <Route path="/unsubscribe" element={<UnsubscribePage />} />
    <Route path="/new/group" element={<RequireUser><NewGroup /></RequireUser>} />
    <Route path="/new/project" element={<RequireUser><NewProject /></RequireUser>} />
    <Route path="/import" handle={mine(imports)} element={<RequireUser><ImportPage /></RequireUser>} />
    <Route path="/import/:id" handle={mine(imports)} element={<RequireUser><ImportDetailPage /></RequireUser>} />
    <Route path="/profile/*" handle={mine(profile)} element={<RequireUser><Profile /></RequireUser>} />
    <Route path="/admin/*" handle={mine(admin)} element={<RequireUser><Admin /></RequireUser>} />
    <Route path="/oauth/authorize" handle={mine(oauth)} element={<RequireUser><OAuthAuthorize /></RequireUser>} />
    <Route path="/-/runners/:id" handle={mine(runners)} element={<RequireUser><RunnerPage /></RequireUser>} />
    <Route path="/-/ui" handle={mine(uiKit)} element={<RequireUser><UiKit /></RequireUser>} />
    <Route path="/*" handle={pathCode} element={<PathRoute />} />
  </>,
);

// A full load: the code of the page the address opens is asked for now, while the session
// is, and the page renders once it is here. Left to load as the page renders, each lazy
// page on the way (the path's, the project's, its section's) showed a Suspense fallback,
// and React holds what replaces a fallback for 300 ms: 600 to 900 ms before a page asked
// for its data. A failure here is the page's to report, when it asks again.
const routeCode = Promise.resolve((matchRoutes(routes, location.pathname)?.at(-1)?.route.handle as RouteCode | undefined)?.(queryClient, location.pathname)).catch(() => {});

function App() {
  const { loading } = useSession();
  const loc = useLocation();
  const pages = useRoutes(routes);
  usePageTop();
  const [coded, setCoded] = useState(false);
  useEffect(() => {
    void routeCode.then(() => setCoded(true));
  }, []);
  // the frame, where the page will be, while we learn who is signed in
  if (loading) return <ShellFrame />;
  // a page's code still loading: the sidebar keeps its menu meanwhile
  const waiting = (
    <>
      <KeepNav />
      <Spinner page />
    </>
  );
  return (
    <Shell>
      <PaletteHost />
      <PageErrorBoundary resetKey={loc.pathname}>
        {/* not a Suspense fallback on a full load: React would hold the page that replaces it */}
        {coded ? <Suspense fallback={waiting}>{pages}</Suspense> : waiting}
      </PageErrorBoundary>
    </Shell>
  );
}

/** The code font once the page has come and the browser is idle: the first path, sha or command shown is in it at once. */
function codeFont() {
  const load = () => [400, 500, 600].forEach((weight) => void document.fonts.load(`${weight} 13px "JetBrains Mono"`).catch(() => {}));
  if ("requestIdleCallback" in window) window.requestIdleCallback(load, { timeout: 2000 });
  else setTimeout(load, 1000);
}

// the first frame in the app's own fonts rather than swapping into them: they load
// meanwhile (a few ms from the cache), 100 ms at most, then the fallback shows as before
const fonts = Promise.race([
  Promise.all(['700 18px "Bricolage Grotesque Variable"', '400 14px "Inter Variable"'].map((f) => document.fonts.load(f))),
  new Promise((done) => setTimeout(done, 100)),
]).catch(() => {});

// and in the language chosen, rather than in English first
void Promise.all([fonts, soon(languageReady)]).then(() => {
  createRoot(document.getElementById("root")!).render(
    <StrictMode>
      <QueryClientProvider client={queryClient}>
        <BrowserRouter>
          <SessionProvider>
            <ThemeProvider>
              <ToastProvider>
                <DialogProvider>
                  <NavProvider>
                    <TitleProvider>
                      <UnsavedGuard />
                      <App />
                    </TitleProvider>
                  </NavProvider>
                </DialogProvider>
              </ToastProvider>
            </ThemeProvider>
          </SessionProvider>
        </BrowserRouter>
      </QueryClientProvider>
    </StrictMode>,
  );
  codeFont();
});
