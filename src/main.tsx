import React, { lazy, Suspense } from "react";
import ReactDOM from "react-dom/client";
import { MotionConfig } from "framer-motion";
import { I18nProvider, initialLanguage } from './i18n';
import "@fontsource-variable/unbounded";
import "@fontsource-variable/geologica";
import "@fontsource-variable/martian-mono/standard.css";
import { applyTheme, readStoredTheme } from "./utils/theme";
import "./index.css";
import "./slate.css";
import { applyAccent, readStoredAccent } from "./utils/accent";

// Install the browser IPC adapter before importing any view. Only development
// and the separate demo build include fixtures, regardless of the URL.
const native = '__TAURI_INTERNALS__' in window;
const canPreview = import.meta.env.DEV || import.meta.env.MODE === 'demo';
const preview = !native && canPreview ? (await import('./preview')).previewTranslations : undefined;
applyTheme(readStoredTheme());

// Apply the last saved accent synchronously, before the first render,
// so non-sunrise users never see a sunrise frame while settings load
// over IPC. The backend value confirms or overwrites this in App.
applyAccent(readStoredAccent());

const isMacWindow = new URLSearchParams(window.location.search).get("platform") === "macos";
if (!isMacWindow) {
  let design = new URLSearchParams(location.search).get("design");
  if (!design) {
    try { design = localStorage.getItem("zapret.design"); }
    catch { /* Use the default layout when storage is unavailable. */ }
  }
  if (design === "v2") document.documentElement.dataset.design = "v2";
}
// Start both local imports together and paint the saved language on the first frame.
const App = lazy(async () => {
  const [{ default: View }, initial] = await Promise.all([
    isMacWindow ? import('./macos/MacApp') : import('./App'),
    initialLanguage(),
  ]);
  return { default: () => <I18nProvider initial={initial} preview={preview}><View /></I18nProvider> };
});

ReactDOM.createRoot(document.getElementById("root") as HTMLElement).render(
  !native && !canPreview ? (
    <main className="grid min-h-screen place-content-center gap-2 p-6 text-center">
      <h1 className="text-xl font-semibold">zapret2</h1>
      <p>Open the desktop app or run <code>npm run demo</code> for the browser preview.</p>
    </main>
  ) : <React.StrictMode>
    <MotionConfig reducedMotion="user">
      <Suspense fallback={null}>
        <App />
      </Suspense>
    </MotionConfig>
  </React.StrictMode>
);
