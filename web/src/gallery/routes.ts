import { Composites } from "./composites";
import { Controls } from "./controls";
import { Data } from "./data";
import { Foundations } from "./foundations";
import { galleryRoot } from "./sheet";
import { Overlays } from "./overlays";

export const galleryRoutes = [
  { path: [galleryRoot, `${galleryRoot}/foundations`], component: Foundations },
  { path: `${galleryRoot}/controls`, component: Controls },
  { path: `${galleryRoot}/overlays`, component: Overlays },
  { path: `${galleryRoot}/data`, component: Data },
  { path: `${galleryRoot}/composites`, component: Composites },
];
