// Only bundled by check-update-window.mjs into a disposable Tauri application.
import { createRoot } from 'react-dom/client';
import { invoke } from '@tauri-apps/api/core';
import { I18nProvider, initialLanguage } from '../../src/i18n';
import { UpdateDialog } from '../../src/components/UpdateDialog';
import { captureUpdateRun, installDownloadedUpdate, startAndConfirm } from '../../src/utils/engineActions';
import { liveStatus } from '../../src/utils/watchdog';

declare const __LAB_VERSIONS__: { current_version: string; latest_version: string };

async function finish(result: string) {
  const status = await liveStatus().catch(() => null);
  return invoke('lab_finish', { report: { result, status } });
}

async function run() {
  const mode = await invoke<string>('lab_ready');
  if (mode.startsWith('resume-')) {
    if (mode === 'resume-switch' || mode === 'resume-stop') await startAndConfirm('manual');
    if (mode === 'resume-stop') await invoke('stop_supervisor');
    await invoke('lab_ready', { actionsDone: true });
    return finish('confirmed');
  }
  if (mode === 'relaunch') return finish('relaunch');
  const idle = mode === 'idle' || mode === 'success-idle';
  if (!idle) await startAndConfirm('original');
  const locale = await initialLanguage();
  const info = { ...__LAB_VERSIONS__, release_notes: 'Local test', release_url: '', asset_sha256: 'a'.repeat(64),
    asset_name: 'fixture.zip', asset_size: 1, published_at: '2026-12-29', update_available: true };
  const confirm = async () => {
    try {
      const original = await captureUpdateRun();
      await invoke('download_update', { confirmed: info });
      if (mode === 'switch') await startAndConfirm('manual');
      if (mode === 'stop') await invoke('stop_supervisor');
      if ((await invoke<unknown[]>('get_sidecar_statuses')).length) throw Error('sidecar');
      await installDownloadedUpdate(original);
    } catch (error: any) {
      await finish(error.recovery ?? error.message ?? String(error));
    }
  };
  createRoot(document.getElementById('app')!).render(
    <I18nProvider initial={locale}>
      <UpdateDialog info={info}
        phase="confirm" engineRunning={!idle} progress={null} error={null}
        onConfirm={confirm} onClose={() => {}} onCancelDownload={() => {}} />
    </I18nProvider>,
  );
  const trigger = () => {
    const button = document.querySelector<HTMLButtonElement>('[role=dialog] .t-btn-primary');
    if (!button) return;
    observer.disconnect();
    button.click();
  };
  const observer = new MutationObserver(trigger);
  observer.observe(document.body, { childList: true, subtree: true });
  trigger();
}
run().catch(error => finish(String(error)));
