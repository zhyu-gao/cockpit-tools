import { useEffect, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { Switch } from '../../components/ui/Switch';
import type { SettingsPageViewProps } from '../SettingsPageView';

interface CodexRemoteControlState {
  configured: boolean;
  enabled: boolean;
  connected: boolean;
  authenticated: boolean;
  bound: boolean;
  url?: string | null;
  deviceId?: string | null;
  pcName?: string | null;
  fixedCode?: string | null;
  instanceId: string;
  lastError?: string | null;
}

/** Codex 远程控制设置：启用开关、网关地址、电脑名称与固定码绑定状态。 */
export function SettingsRemoteControlPanel({ t }: { t: SettingsPageViewProps['t'] }) {
  const [remoteState, setRemoteState] = useState<CodexRemoteControlState | null>(null);
  const [enabled, setEnabled] = useState(false);
  const [url, setUrl] = useState('');
  const [pcName, setPcName] = useState('');
  const [saving, setSaving] = useState(false);
  const [feedback, setFeedback] = useState<{ error: boolean; text: string }>();

  useEffect(() => {
    let active = true;
    void invoke<CodexRemoteControlState>('codex_remote_control_get_state').then(remote => {
      if (!active) return;
      setRemoteState(remote);
      setEnabled(remote.enabled);
      setUrl(remote.url || '');
      setPcName(remote.pcName || '');
    }).catch(error => {
      if (active) setFeedback({ error: true, text: String(error) });
    });
    return () => { active = false; };
  }, []);

  const handleSave = async () => {
    setSaving(true);
    setFeedback(undefined);
    try {
      const remote = await invoke<CodexRemoteControlState>('codex_remote_control_save_config', {
        url: url.trim(),
        pcName: pcName.trim() || null,
        enabled,
      });
      setRemoteState(remote);
      setUrl(remote.url || '');
      setPcName(remote.pcName || '');
    } catch (error) {
      setFeedback({ error: true, text: String(error) });
    } finally {
      setSaving(false);
    }
  };

  const handleResetPairing = async () => {
    setSaving(true);
    setFeedback(undefined);
    try {
      const remote = await invoke<CodexRemoteControlState>('codex_remote_control_reset_pairing');
      setRemoteState(remote);
    } catch (error) {
      setFeedback({ error: true, text: String(error) });
    } finally {
      setSaving(false);
    }
  };

  const statusText = remoteState?.lastError
    || (remoteState?.bound
      ? t('settings.network.codexRemoteControlBound', '已绑定')
      : remoteState?.authenticated
        ? t('settings.network.codexRemoteControlWaitingPair', '等待固定码绑定')
        : remoteState?.connected
          ? t('settings.network.codexRemoteControlConnected', '已连接网关')
          : t('settings.network.codexRemoteControlDisconnected', '未连接'));

  return (
    <>
      <h3 className="group-title">{t('settings.network.codexRemoteControlTitle', 'Codex 远程控制')}</h3>
      <div className="settings-group">
        <div className="settings-row">
          <div className="row-label">
            <div className="row-title">{t('settings.network.codexRemoteControlEnabled', '启用远程控制')}</div>
            <div className="row-desc">
              {t('settings.network.codexRemoteControlDesc', '通过已配置的远程网关控制当前 Cockpit 管理的 Codex 桌面实例。')}
            </div>
          </div>
          <div className="row-control">
            <Switch
              aria-label={t('settings.network.codexRemoteControlEnabled', '启用远程控制')}
              checked={enabled}
              disabled={saving}
              onChange={event => setEnabled(event.target.checked)}
            />
          </div>
        </div>
        <div className="settings-row">
          <div className="row-label">
            <div className="row-title">{t('settings.network.codexRemoteControlGateway', '远程网关地址')}</div>
            <div className="row-desc">{t('settings.network.codexRemoteControlGatewayDesc', '填写网关根地址，例如 https://codex.example.com')}</div>
          </div>
          <div className="row-control">
            <input
              type="url"
              className="settings-input"
              value={url}
              disabled={saving}
              onChange={event => setUrl(event.target.value)}
              placeholder="https://"
            />
          </div>
        </div>
        <div className="settings-row">
          <div className="row-label">
            <div className="row-title">{t('settings.network.codexRemoteControlPcName', '电脑名称')}</div>
          </div>
          <div className="row-control">
            <input
              type="text"
              className="settings-input"
              value={pcName}
              disabled={saving}
              onChange={event => setPcName(event.target.value)}
              placeholder={t('settings.network.codexRemoteControlPcNamePlaceholder', '当前电脑')}
            />
          </div>
        </div>
        {remoteState?.configured && (
          <div className="settings-row">
            <div className="row-label">
              <div className="row-title">{t('settings.network.codexRemoteControlStatus', '连接状态')}</div>
              <div className="row-desc">{statusText}</div>
            </div>
            <div className="row-control" style={{ display: 'flex', gap: '8px', alignItems: 'center' }}>
              <span style={{ fontFamily: 'var(--font-mono)', fontSize: '14px' }}>
                {remoteState.fixedCode || '--'}
              </span>
              <button
                className="btn btn-secondary"
                type="button"
                disabled={saving}
                onClick={handleResetPairing}
              >
                {t('settings.network.codexRemoteControlResetPairing', '重置固定码')}
              </button>
            </div>
          </div>
        )}
        <div className="settings-row">
          <div className="row-label">
            <div className="row-desc">
              {t('settings.network.codexRemoteControlSaveHint', '保存后请在远程网页中输入固定码绑定电脑。')}
            </div>
            {feedback && (
              <div
                className="row-desc"
                role={feedback.error ? 'alert' : 'status'}
                style={feedback.error ? { color: 'var(--text-negative)' } : undefined}
              >
                {feedback.text}
              </div>
            )}
          </div>
          <div className="row-control">
            <button
              className="btn btn-secondary"
              type="button"
              disabled={saving}
              onClick={handleSave}
            >
              {saving
                ? t('settings.network.codexRemoteControlSaving', '保存中...')
                : t('settings.network.codexRemoteControlSave', '保存并连接')}
            </button>
          </div>
        </div>
      </div>
    </>
  );
}
