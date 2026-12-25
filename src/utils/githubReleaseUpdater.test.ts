import test from 'node:test';
import assert from 'node:assert/strict';
import { checkGithubReleaseUpdate, compareReleaseVersions } from './githubReleaseUpdater';

test('compareReleaseVersions handles v prefixes and numeric segments', () => {
  assert.equal(compareReleaseVersions('v1.6.10', '1.6.9'), 1);
  assert.equal(compareReleaseVersions('1.6.8', '1.6.9'), -1);
  assert.equal(compareReleaseVersions('v1.6.9', '1.6.9'), 0);
  assert.equal(compareReleaseVersions('1.10.0', '1.9.9'), 1);
});

test('checkGithubReleaseUpdate returns null when no newer version is reported', async () => {
  const invokeFn = async () => null;
  const none = await checkGithubReleaseUpdate(false, {
    getVersionFn: async () => '1.6.10',
    invokeFn: invokeFn as never,
    createChannelFn: () => ({ onmessage: null }) as never,
  });
  assert.equal(none, null);

  const older = await checkGithubReleaseUpdate(false, {
    getVersionFn: async () => '1.6.10',
    invokeFn: (async () => ({
      version: '1.6.8', tagName: 'v1.6.8', currentVersion: '1.6.10',
      notes: '', htmlUrl: '', downloadUrl: '', assetName: '', assetSize: 0,
    })) as never,
    createChannelFn: () => ({ onmessage: null }) as never,
  });
  assert.equal(older, null);
});

test('checkGithubReleaseUpdate downloads then installs via our Rust commands', async () => {
  const calls: Array<{ name: string; args: Record<string, unknown> }> = [];
  let lastChannel: { onmessage: ((event: unknown) => void) | null } | null = null;
  const deps = {
    getVersionFn: async () => '1.6.10',
    invokeFn: (async (name: string, args: Record<string, unknown>) => {
      if (name === 'check_github_release_update') {
        assert.deepEqual(args, { currentVersion: '1.6.10', portable: false });
        return {
          version: '1.6.11', tagName: 'v1.6.11', currentVersion: '1.6.10',
          notes: '## 更新日志（中文）\n\n修复检查更新来源',
          htmlUrl: 'https://github.com/zhyu-gao/cockpit-tools/releases/tag/v1.6.11',
          downloadUrl: 'https://github.com/zhyu-gao/cockpit-tools/releases/download/v1.6.11/Cockpit.Tools_1.6.11_x64-setup.exe',
          assetName: 'Cockpit.Tools_1.6.11_x64-setup.exe', assetSize: 47448976,
        };
      }
      calls.push({ name, args });
      if (name === 'download_nsis_update_package') return 'C:\\Temp\\Cockpit.Tools_1.6.11_x64-setup.exe';
      return undefined;
    }) as never,
    createChannelFn: () => {
      const channel = { onmessage: null as ((event: unknown) => void) | null };
      lastChannel = channel;
      return channel as never;
    },
  };

  const update = await checkGithubReleaseUpdate(false, deps);
  assert.ok(update);
  assert.equal(update.version, '1.6.11');
  assert.equal(update.currentVersion, '1.6.10');
  assert.match(update.body ?? '', /修复检查更新来源/);
  assert.equal(
    (update.rawJson as Record<string, string>).html_url,
    'https://github.com/zhyu-gao/cockpit-tools/releases/tag/v1.6.11',
  );

  await assert.rejects(update.install(), /安装包尚未下载完成/);

  const events: string[] = [];
  await update.download((event) => events.push(event.event));
  lastChannel!.onmessage!({ event: 'Started', data: { contentLength: 100 } });
  lastChannel!.onmessage!({ event: 'Progress', data: { chunkLength: 100 } });
  lastChannel!.onmessage!({ event: 'Finished' });
  assert.deepEqual(events, ['Started', 'Progress', 'Finished']);
  assert.equal(calls[0].name, 'download_nsis_update_package');
  assert.equal(calls[0].args.version, '1.6.11');

  await update.install();
  assert.deepEqual(calls[1], {
    name: 'install_nsis_update_package_and_exit',
    args: { packagePath: 'C:\\Temp\\Cockpit.Tools_1.6.11_x64-setup.exe' },
  });
  await update.close();
});
