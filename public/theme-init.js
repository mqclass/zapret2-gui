// Applies the persisted UI theme before first paint to avoid a flash of the
// wrong theme. Loaded synchronously from <head> so it runs before rendering.
// (Extracted from an inline <script> so the app can ship a strict
// Content-Security-Policy without 'unsafe-inline'. Mirrors utils/theme.ts.)
try {
  var t = localStorage.getItem("zapret2.theme");
  var ok = ["dawn", "dusk", "aurora", "ocean", "sakura", "graphite", "mist", "daylight"];
  document.documentElement.dataset.theme = ok.indexOf(t) >= 0 ? t : "dawn";
} catch (e) {
  document.documentElement.dataset.theme = "dawn";
}
