import "@ui-sdk/core/layer.css";
import "@ui-sdk/core/web.css";
import "./styles/fonts.css";
import "./styles/braid.css";
import "./styles/reset.css";
import { createRouter } from "@solidjs/router";
import { render } from "@solidjs/web";
import { ConfirmHost } from "./components/ui/alert-dialog";
import { ToastRegion } from "./components/ui/toast";
import { AppShell } from "./features/shell/app-shell";
import { AppPreferences } from "./features/shell/preferences";
import { ShortcutsDialog } from "./features/shell/shortcuts-dialog";
import AccountSettings from "./routes/account-settings";
import Blob from "./routes/blob";
import Branches from "./routes/branches";
import Code from "./routes/code";
import Commit from "./routes/commit";
import Commits from "./routes/commits";
import Conflicts from "./routes/conflicts";
import DeviceLogin from "./routes/device-login";
import EmptyRepo from "./routes/empty-repo";
import Inbox from "./routes/inbox";
import Issue from "./routes/issue";
import Issues from "./routes/issues";
import MergeQueue from "./routes/merge-queue";
import NewPullRequest from "./routes/new-pull-request";
import NewRepo from "./routes/new-repo";
import NotFound from "./routes/not-found";
import PipelineRun from "./routes/pipeline-run";
import Pipelines from "./routes/pipelines";
import PullRequestFiles from "./routes/pull-request-files";
import PullRequest from "./routes/pull-request";
import PullRequests from "./routes/pull-requests";
import Releases from "./routes/releases";
import RepoSettings from "./routes/repo-settings";
import Search from "./routes/search";
import Session from "./routes/session";
import Sessions from "./routes/sessions";
import Setup from "./routes/setup";
import SignIn from "./routes/sign-in";
import TwoFactor from "./routes/two-factor";

const galleryRoutes = import.meta.env.DEV ? (await import("./gallery/routes")).galleryRoutes : [];

const Router = createRouter({
  routes: [
    ...galleryRoutes,
    {
      path: "/",
      component: AppShell,
      children: [
        { path: ["/", "/inbox"], component: Inbox },
        { path: "/search", component: Search },
        { path: "/new", component: NewRepo },
        { path: "/settings/:section?", component: AccountSettings },
        { path: "/login", component: SignIn },
        { path: "/login/2fa", component: TwoFactor },
        { path: "/login/device", component: DeviceLogin },
        { path: "/setup", component: Setup },
        {
          path: "/:repo",
          children: [
            { path: "/", component: EmptyRepo },
            { path: "/tree/:ref/*file", component: Code },
            { path: "/blob/:ref/*file", component: Blob },
            { path: "/commits/:ref", component: Commits },
            { path: "/commit/:sha", component: Commit },
            { path: "/branches", component: Branches },
            { path: "/releases", component: Releases },
            { path: "/issues", component: Issues },
            { path: "/issues/:id", component: Issue },
            { path: "/pulls", component: PullRequests },
            { path: "/pulls/:n", component: PullRequest },
            { path: "/pulls/:n/files", component: PullRequestFiles },
            { path: "/pulls/:n/conflicts", component: Conflicts },
            {
              // The router matches one parameter per URL segment.
              path: "/compare/:range",
              matchFilters: { range: /^.+\.\.\..+$/ },
              component: NewPullRequest,
            },
            { path: "/queue", component: MergeQueue },
            { path: "/sessions", component: Sessions },
            { path: "/sessions/:id", component: Session },
            { path: "/pipelines", component: Pipelines },
            { path: "/pipelines/:run", component: PipelineRun },
            { path: "/settings/:section?", component: RepoSettings },
          ],
        },
        { path: "*rest", component: NotFound },
      ],
    },
  ],
});

render(
  () => (
    <AppPreferences>
      <ShortcutsDialog>
        <Router />
      </ShortcutsDialog>
      <ToastRegion />
      <ConfirmHost />
    </AppPreferences>
  ),
  document.getElementById("root")!,
);
