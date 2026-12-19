import "@ui-sdk/core/layer.css";
import "@ui-sdk/core/web.css";
import "./styles/fonts.css";
import "./styles/braid.css";
import { createRouter } from "@solidjs/router";
import { render } from "@solidjs/web";
import Home from "./routes/home";

const galleryRoutes = import.meta.env.DEV ? (await import("./gallery/routes")).galleryRoutes : [];

const Router = createRouter({
  routes: [{ path: "/", component: Home }, ...galleryRoutes],
});

render(() => <Router />, document.getElementById("root")!);
