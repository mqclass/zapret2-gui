import type React from "react";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { invoke } from "@tauri-apps/api/core";

const INTERACTIVE = "button, input, select, textarea, a, [role='button'], [data-no-drag]";

export function toggleMaximizeWindow(): void {
  getCurrentWindow()
    .toggleMaximize()
    .catch(() => {
      invoke("window_toggle_maximize").catch((e) => console.error("Maximize error:", e));
    });
}

/**
 * One mousedown handler for the custom title areas (top bar, sidebar
 * wordmark). A single press starts a native window drag; the second press
 * of a double-click toggles maximize instead.
 *
 * Do NOT combine this with `data-tauri-drag-region` or an onDoubleClick:
 * Tauri's own drag-region script also toggles maximize on double-click,
 * so the window maximized and immediately restored, and the second press
 * started a drag that pulled a maximized window back out.
 */
export function handleTitleMouseDown(e: React.MouseEvent): void {
  if (e.button !== 0) return;
  if ((e.target as HTMLElement).closest(INTERACTIVE)) return;
  e.preventDefault();
  // Chromium also counts a third quick press. It should start a drag again,
  // not immediately undo the maximize from the double-click.
  if (e.detail === 2) {
    toggleMaximizeWindow();
    return;
  }
  getCurrentWindow()
    .startDragging()
    .catch(() => {
      invoke("window_start_dragging").catch((err) => console.error("window_start_dragging error:", err));
    });
}
