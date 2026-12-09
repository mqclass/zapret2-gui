import { invoke } from "@tauri-apps/api/core";

export interface MacStatus {
  helperInstalled: boolean;
  running: boolean;
  strategy: string | null;
  error: string | null;
  version: string | null;
}

export interface MacStrategy {
  id: string;
  name: string;
  description: string;
}

export const mac = {
  status: () => invoke<MacStatus>("macos_status"),
  strategies: () => invoke<MacStrategy[]>("macos_strategies"),
  start: (strategy: string) => invoke<void>("macos_start", { strategy }),
  stop: () => invoke<void>("macos_stop"),
  logs: () => invoke<string[]>("macos_logs"),
  installHelper: () => invoke<void>("macos_install_helper"),
  uninstallHelper: () => invoke<void>("macos_uninstall_helper"),
  getList: () => invoke<string>("macos_get_list"),
  saveList: (contents: string) => invoke<void>("macos_save_list", { contents }),
  updateList: () => invoke<string>("macos_update_list"),
  resetList: () => invoke<string>("macos_reset_list"),
  getAutostart: () => invoke<boolean>("macos_get_autostart"),
  setAutostart: (enabled: boolean) => invoke<void>("macos_set_autostart", { enabled }),
};
