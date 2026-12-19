import { createRouter } from "@solidjs/router";
import { render } from "@solidjs/web";
import Home from "./routes/home";

const Router = createRouter({
  routes: [{ path: "/", component: Home }],
});

render(() => <Router />, document.getElementById("root")!);
