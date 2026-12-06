import { useCallback, useEffect, useState } from 'react';
import { Check, Download, Layers, LoaderCircle } from 'lucide-react';
import { api, type BanditDevice, type BanditProgress, type BanditStatus } from './api';

export function useBanditSetup(open: boolean, projectRunning: boolean, notify: (message: string) => void) {
  const [status, setStatus] = useState<BanditStatus>();
  const [progress, setProgress] = useState<BanditProgress>();
  const [pending, setPending] = useState<'status' | 'device' | 'install'>();
  const [error, setError] = useState('');

  const load = useCallback(async () => {
    setPending('status');
    setError('');
    try {
      setStatus(await api.banditStatus());
    } catch (failure) {
      setError(String(failure));
    } finally {
      setPending(undefined);
    }
  }, []);

  useEffect(() => {
    if (!open || projectRunning || pending) return;
    let cancelled = false;
    void api.banditStatus().then(value => {
      if (!cancelled) setStatus(value);
    }).catch(failure => {
      if (!cancelled) setError(String(failure));
    });
    return () => { cancelled = true; };
  }, [open, projectRunning, pending]);

  async function changeDevice(device: BanditDevice) {
    setPending('device');
    setError('');
    try {
      setStatus(await api.banditDevice(device));
    } catch (failure) {
      setError(String(failure));
    } finally {
      setPending(undefined);
    }
  }

  async function install() {
    setPending('install');
    setProgress(undefined);
    setError('');
    try {
      setStatus(await api.installBandit(setProgress));
      notify('BandIt is ready for offline soundtrack separation.');
    } catch (failure) {
      setError(String(failure));
    } finally {
      setPending(undefined);
      setProgress(undefined);
    }
  }

  return { status, progress, pending, error, load, changeDevice, install, projectRunning };
}

export function BanditSettings({ setup }: { setup: ReturnType<typeof useBanditSetup> }) {
  const { status, progress, pending, error, projectRunning } = setup;
  const ready = !!(status?.model_installed && status.runtime_installed);
  const downloading = progress?.stage === 'downloading_model' ? progress : undefined;
  const installing = pending === 'install';
  const message = downloading
    ? (downloading.downloaded >= downloading.total
      ? 'Verifying the BandIt model…'
      : `${Math.floor(downloading.downloaded / 1_000_000)} of ${Math.round(downloading.total / 1_000_000)} MB`)
    : progress?.stage === 'installing_runtime'
      ? `Installing the ${status?.device === 'cuda' ? 'NVIDIA' : 'CPU'} runtime…`
      : 'Preparing the download…';

  return <section className="workspace-card preferences settings-card bandit-setup" aria-labelledby="bandit-heading">
    <div className="bandit-heading">
      <span className="model-icon" aria-hidden="true"><Layers size={20}/></span>
      <div><h2 id="bandit-heading">Soundtrack separation</h2><p>Keep music and sound effects when replacing dialogue.</p></div>
      {status && <span className={ready ? 'complete-badge' : 'bandit-status'}>{installing ? 'Setting up' : ready ? 'Ready offline' : 'Setup needed'}</span>}
    </div>
    <div className="bandit-controls">
      <div className="bandit-description">
        <strong>BandIt v2</strong>
        <p>{status?.model_installed ? 'Model saved on this device.' : '447 MB model, plus a one-time runtime download.'} Local processing adds no API charges.</p>
      </div>
      {status?.cuda_supported && <label>Processing device
        <select value={status.device} disabled={!!pending || projectRunning} onChange={event => void setup.changeDevice(event.target.value as BanditDevice)}>
          <option value="cpu">CPU</option>
          <option value="cuda">NVIDIA GPU (CUDA)</option>
        </select>
      </label>}
    </div>
    {status?.device === 'cuda' && !status.runtime_installed && <p className="bandit-note">The NVIDIA runtime is a larger download than the CPU runtime.</p>}
    {installing && <div className="bandit-progress">
      <p role="status"><LoaderCircle className="spin" size={16}/>{message}</p>
      {downloading && downloading.downloaded < downloading.total && <progress aria-label="BandIt model download" value={downloading.downloaded} max={downloading.total}/>}
    </div>}
    {error && <div className="error bandit-error" role="alert">{error}</div>}
    <div className="bandit-actions">
      {status ? ready ? <span className="bandit-ready"><Check size={17}/> Model and runtime installed</span>
        : <button className="button primary" disabled={!!pending || projectRunning} onClick={() => void setup.install()}>
          <Download size={17}/> {installing ? 'Setting up BandIt…' : error ? 'Retry setup' : status.model_installed ? 'Install runtime' : 'Download BandIt'}
        </button> : error
        ? <button className="button secondary" disabled={!!pending} onClick={() => void setup.load()}>Check setup again</button>
        : <p role="status">Checking local setup…</p>}
      {projectRunning && !ready && !installing && <small>Setup is available after the current job finishes.</small>}
    </div>
  </section>;
}
