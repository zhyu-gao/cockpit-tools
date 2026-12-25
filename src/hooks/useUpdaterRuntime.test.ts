import test from 'node:test';
import assert from 'node:assert/strict';
import { deferred, loadHookModule, settlePromises } from '../../tests/helpers/reactHookHarness';
import { sanitizeUpdaterErrorMessage } from '../utils/updaterRetry';
import { canInstallUpdateInAppForRuntime } from '../utils/linuxUpdateProgress';
import type { UpdateRuntimeInfo } from '../types/updater';

test('Windows checks use our GitHub Releases bridge and recover from a failed runtime probe', async () => {
  const probe = deferred<UpdateRuntimeInfo>();
  let calls = 0;
  const log: string[] = [];
  const bridgePortableCalls: boolean[] = [];
  const pluginTargets: string[] = [];
  const runtime = {
    platform: 'windows', windows_portable: true, updater_target: 'windows-x86_64-nsis',
    linux_install_kind: 'unknown', linux_managed_install_supported: false,
  };
  const hook = loadHookModule(new URL('./useUpdaterRuntime.ts', import.meta.url), {
    '@tauri-apps/api/core': { invoke(name: string) {
      assert.equal(name, 'get_update_runtime_info');
      return ++calls === 1 ? probe.promise : Promise.resolve(runtime);
    } },
    '@tauri-apps/plugin-updater': { check({ target }: { target: string }) { pluginTargets.push(target); } },
    '../utils/updaterRetry': { sanitizeUpdaterErrorMessage },
    '../utils/githubReleaseUpdater': {
      checkGithubReleaseUpdate: async (portable: boolean) => { bridgePortableCalls.push(portable); return null; },
      isWindowsPlatform: () => true,
    },
  }, { console: { error() {} } });
  const writeLog = (_: string, message: string) => log.push(message);
  const state = hook.render(() => hook.exports.useUpdaterRuntime(writeLog));
  hook.replayEffects();
  const pending = state.loadUpdateRuntimeInfo();
  assert.equal(calls, 1);
  assert.equal(state.updateRuntimeInfoLoaded, false);
  probe.reject(new Error('UPDATE_RUNTIME_DETECTION_TIMEOUT'));
  assert.equal(await pending, null);
  await settlePromises();
  assert.equal(log.length, 1);
  const failed = hook.flush();
  assert.equal(failed.updateRuntimeInfoLoaded, true);
  assert.equal(canInstallUpdateInAppForRuntime(failed.updateRuntimeInfo, true), false);

  // Runtime probe re-check on runUpdaterCheck recovers and returns cached runtime
  await failed.runUpdaterCheck();
  assert.deepEqual(bridgePortableCalls, [true]);
  assert.deepEqual(pluginTargets, []);

  // Explicit null runtime (probe unavailable): falls back to OS check (isWindowsPlatform=true)
  await failed.runUpdaterCheck(null);
  assert.deepEqual(bridgePortableCalls, [true, false]);
  assert.deepEqual(pluginTargets, []);

  // Installed NSIS Windows runtime: passes windows_portable=false
  const installed = { ...runtime, windows_portable: false };
  await failed.runUpdaterCheck(installed);
  assert.deepEqual(bridgePortableCalls, [true, false, false]);
  hook.unmount();
});

test('non-Windows checks still use the Tauri updater plugin', async () => {
  const pluginTargets: string[] = [];
  let bridgeCalls = 0;
  const hook = loadHookModule(new URL('./useUpdaterRuntime.ts', import.meta.url), {
    '@tauri-apps/api/core': { invoke: async () => ({ platform: 'darwin', updater_target: 'darwin-aarch64' }) },
    '@tauri-apps/plugin-updater': { check({ target }: { target: string }) { pluginTargets.push(target); return Promise.resolve(null); } },
    '../utils/updaterRetry': { sanitizeUpdaterErrorMessage },
    '../utils/githubReleaseUpdater': {
      checkGithubReleaseUpdate: async () => { bridgeCalls++; return null; },
      isWindowsPlatform: () => false,
    },
  }, { console: { error() {} } });
  const state = hook.render(() => hook.exports.useUpdaterRuntime(() => {}));
  await state.runUpdaterCheck({ platform: 'darwin', updater_target: 'darwin-aarch64' } as never);
  assert.deepEqual(pluginTargets, ['darwin-aarch64']);
  assert.equal(bridgeCalls, 0);
  hook.unmount();
});
