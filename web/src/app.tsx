import "@ui-sdk/core/layer.css";
import "@ui-sdk/core/web.css";
import "./styles/fonts.css";
import "./styles/braid.css";
import { createRouter } from "@solidjs/router";
import { render } from "@solidjs/web";
import Home from "./routes/home";

const Router = createRouter({
  routes: [{ path: "/", component: Home }],
});

render(() => <Router />, document.getElementById("root")!);
