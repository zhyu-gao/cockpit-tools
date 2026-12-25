import { Channel, invoke } from '@tauri-apps/api/core';
import { getVersion } from '@tauri-apps/api/app';
import type { DownloadEvent, Update as UpdaterUpdate } from '@tauri-apps/plugin-updater';

export interface GithubReleaseUpdateInfo {
  version: string;
  tagName: string;
  currentVersion: string;
  notes: string;
  htmlUrl: string;
  downloadUrl: string;
  assetName: string;
  assetSize: number;
}

interface GithubReleaseUpdaterDeps {
  getVersionFn: () => Promise<string>;
  invokeFn: typeof invoke;
  createChannelFn: <T>() => Channel<T>;
}

export function isWindowsPlatform(): boolean {
  if (typeof navigator === 'undefined') return false;
  const navWithUAData = navigator as Navigator & { userAgentData?: { platform?: string } };
  const platform = navWithUAData.userAgentData?.platform || navigator.platform || '';
  return platform.toLowerCase().includes('win');
}

export function parseReleaseVersion(value: string): [number, number, number] | null {
  const match = value.trim().replace(/^[vV]/, '').match(/^(\d+)\.(\d+)\.(\d+)/);
  if (!match) return null;
  return [Number(match[1]), Number(match[2]), Number(match[3])];
}

export function compareReleaseVersions(a: string, b: string): number {
  const left = parseReleaseVersion(a);
  const right = parseReleaseVersion(b);
  if (!left || !right) return 0;
  for (let i = 0; i < 3; i++) {
    if (left[i] !== right[i]) return left[i] > right[i] ? 1 : -1;
  }
  return 0;
}

/**
 * Checks our own GitHub Releases and returns an Update-compatible handle backed by
 * unsigned NSIS package download and silent install (no Tauri signing keys required).
 */
export async function checkGithubReleaseUpdate(
  portable: boolean,
  depsOverride?: Partial<GithubReleaseUpdaterDeps>,
): Promise<UpdaterUpdate | null> {
  const deps: GithubReleaseUpdaterDeps = {
    getVersionFn: getVersion,
    invokeFn: invoke,
    createChannelFn: <T>() => new Channel<T>(),
    ...depsOverride,
  };
  const currentVersion = await deps.getVersionFn();
  const info = await deps.invokeFn<GithubReleaseUpdateInfo | null>('check_github_release_update', {
    currentVersion,
    portable,
  });
  if (!info || compareReleaseVersions(info.version, currentVersion) <= 0) {
    return null;
  }

  let downloadedPath: string | null = null;
  const handle = {
    currentVersion: info.currentVersion,
    version: info.version,
    body: info.notes,
    rawJson: {
      html_url: info.htmlUrl,
      download_url: info.downloadUrl,
      url: info.downloadUrl,
    },
    async download(onEvent?: (event: DownloadEvent) => void) {
      const channel = deps.createChannelFn<DownloadEvent>();
      channel.onmessage = (event: DownloadEvent) => {
        onEvent?.(event);
      };
      downloadedPath = await deps.invokeFn<string>('download_nsis_update_package', {
        version: info.version,
        downloadUrl: info.downloadUrl,
        onEvent: channel,
      });
    },
    async install() {
      if (!downloadedPath) {
        throw new Error('更新安装包尚未下载完成');
      }
      await deps.invokeFn('install_nsis_update_package_and_exit', {
        packagePath: downloadedPath,
      });
    },
    async close() {
      // Keep downloaded installer on disk: install() may run after other handles close.
    },
  };
  return handle as unknown as UpdaterUpdate;
}
