import React, { lazy, Suspense } from "react";
import ReactDOM from "react-dom/client";
import { MotionConfig } from "framer-motion";
import "@fontsource-variable/unbounded";
import "@fontsource-variable/geologica";
import "@fontsource-variable/martian-mono/standard.css";
import { applyTheme, readStoredTheme } from "./utils/theme";
import "./index.css";
import "./slate.css";
import { applyAccent, readStoredAccent } from "./utils/accent";

if (import.meta.env.DEV && !('__TAURI_INTERNALS__' in window) && location.search.includes('preview=1')) {
  await import('./preview');
}
applyTheme(readStoredTheme());

// Apply the last saved accent synchronously, before the first render,
// so non-sunrise users never see a sunrise frame while settings load
// over IPC. The backend value confirms or overwrites this in App.
applyAccent(readStoredAccent());

const isMacWindow = new URLSearchParams(window.location.search).get("platform") === "macos";
if (!isMacWindow) {
  const design = new URLSearchParams(location.search).get("design");
  if (design === "v2" || (!design && localStorage.getItem("zapret.design") === "v2")) {
    document.documentElement.dataset.design = "v2";
  }
}
const App = isMacWindow ? lazy(() => import("./macos/MacApp")) : lazy(() => import("./App"));

ReactDOM.createRoot(document.getElementById("root") as HTMLElement).render(
  <React.StrictMode>
    <MotionConfig reducedMotion="user">
      <Suspense fallback={null}>
        <App />
      </Suspense>
    </MotionConfig>
  </React.StrictMode>
);
