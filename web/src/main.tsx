import "@fontsource-variable/inter";
import "@fontsource-variable/bricolage-grotesque";
import "@fontsource/jetbrains-mono/400.css";
import "@fontsource/jetbrains-mono/500.css";
import "@fontsource/jetbrains-mono/600.css";
import { StrictMode, Suspense, useEffect, useLayoutEffect, useState } from "react";
import { createRoot } from "react-dom/client";
import { BrowserRouter, Route, createRoutesFromElements, matchRoutes, useLocation, useRoutes } from "react-router-dom";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { chunk, pageCode } from "./lazy";
import { languageReady, soon, withWords } from "./i18n";
import { PathRoute, pathCode } from "./pages/PathRoute";
import { ApiError, setOnMineChanged, setOnProjectWrite } from "./api/client";
import { justFailed } from "./api/query";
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
import { InPage, useArrived, Whole } from "./shell/arrive";
import { useGoing } from "./shell/heading";
import { whenIdle } from "./shell/platform";
import { PageTop } from "./shell/scroll";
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
const uiKit = chunk(withWords(["account", "ci", "code", "commits", "issues", "mergeRequests", "milestones", "overview", "smartView", "turns"], () => import("./pages/UiKit")));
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
      // asked whatever the browser says of the network, which may not be needed (a server on this
      // machine): held until it is back, a page would stay empty
      networkMode: "always",
      refetchOnReconnect: true,
      // what a page waited for and did not get is said as it shows, not asked again as it mounts
      retryOnMount: ({ state }) => !justFailed(state),
    },
    mutations: { networkMode: "always" },
  },
});

setOnMineChanged(() => refreshMine(queryClient));
// what needs attention in a project (its menu's notes, the Overview's For you) after a write to
// it: once per burst; where its branches stand, and how far a change got, by the next page that says
// it (a merge request just opened, or merged; a release)
const attentionTimers = new Map<number, number>();
setOnProjectWrite((id) => {
  for (const key of ["graph", "reach"]) void queryClient.invalidateQueries({ queryKey: [key, id], refetchType: "none" });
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
const routeCode = (pathname: string) => Promise.resolve((matchRoutes(routes, pathname)?.at(-1)?.route.handle as RouteCode | undefined)?.(queryClient, pathname)).catch(() => {});
pageCode.ask = routeCode;
const firstCode = routeCode(location.pathname);

/** While a navigation is on its way, the page left still on screen: asks at once for what a full load
 *  of its address does (above), and once it has lasted shows a line under the top bar. */
function OnTheWay() {
  const going = useGoing();
  const to = going?.another ? going.pathname : undefined;
  useLayoutEffect(() => {
    if (to) void routeCode(to);
  }, [to]);
  useEffect(() => {
    if (!to) return;
    // a double click goes there once: the router, still on the page left, would keep it twice in the history
    const twice = (e: MouseEvent) => {
      const link = (e.target as Element | null)?.closest?.("a[href]") as HTMLAnchorElement | null;
      if (link?.href === window.location.href && !link.target && !(e.metaKey || e.ctrlKey || e.shiftKey || e.altKey)) e.preventDefault();
    };
    document.addEventListener("click", twice, true);
    return () => document.removeEventListener("click", twice, true);
  }, [to]);
  return to ? <Spinner page /> : null;
}

function App() {
  const { loading } = useSession();
  const loc = useLocation();
  const pages = useRoutes(routes);
  useArrived();
  const [coded, setCoded] = useState(false);
  useEffect(() => {
    void firstCode.then(() => setCoded(true));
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
      <OnTheWay />
      <PageErrorBoundary resetKey={loc.pathname}>
        {/* not a Suspense fallback on a full load: React would hold the page that replaces it */}
        {coded ? (
          <InPage value={true}>
            <Suspense fallback={waiting}>
              <PageTop />
              {pages}
            </Suspense>
          </InPage>
        ) : (
          waiting
        )}
        <Whole />
      </PageErrorBoundary>
    </Shell>
  );
}

/** The code font once the page has come and the browser is idle: the first path, sha or command shown is in it at once. */
const codeFont = () => whenIdle(() => [400, 500, 600].forEach((weight) => void document.fonts.load(`${weight} 13px "JetBrains Mono"`).catch(() => {})));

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
