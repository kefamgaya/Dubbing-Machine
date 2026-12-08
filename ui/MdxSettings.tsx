import { useEffect, useState } from 'react';
import { Check, Download, Layers, LoaderCircle } from 'lucide-react';
import { api, mdxModels, type BanditDevice, type MdxModel, type MdxStatus, type SetupProgress } from './api';

export function MdxSettings({ initialModel, busy, installState, notify }: {
  initialModel: MdxModel;
  busy: boolean;
  installState: (installing: boolean) => void;
  notify: (message: string) => void;
}) {
  const [model, setModel] = useState(initialModel);
  const [status, setStatus] = useState<MdxStatus>();
  const [pending, setPending] = useState<'loading' | 'device' | 'install'>();
  const [progress, setProgress] = useState<SetupProgress>();
  const [error, setError] = useState('');

  useEffect(() => {
    let active = true;
    if (!busy) void api.mdxStatus().then(value => { if (active) setStatus(value); })
      .catch(failure => { if (active) setError(String(failure)); });
    return () => { active = false; };
  }, [busy]);

  async function updateStatus(action: 'loading' | 'device' | 'install', request: () => Promise<MdxStatus>) {
    setPending(action);
    setError('');
    if (action === 'install') installState(true);
    try {
      setStatus(await request());
      if (action === 'install') notify(`${mdxModels[model]} is ready for offline separation.`);
    } catch (failure) {
      setError(String(failure));
    } finally {
      if (action === 'install') installState(false);
      setPending(undefined);
      setProgress(undefined);
    }
  }

  const selected = status?.models.find(entry => entry.model === model);
  const ready = selected?.installed && status?.runtime_installed;
  const locked = busy || !!pending;
  const downloading = progress?.stage === 'downloading_model' ? progress : undefined;
  const message = downloading
    ? downloading.downloaded >= downloading.total
      ? 'Verifying model weights…'
      : `${Math.floor(downloading.downloaded / 1_000_000)} of ${Math.round(downloading.total / 1_000_000)} MB`
    : progress?.stage === 'installing_runtime'
      ? `Installing the ${status?.device === 'cuda' ? 'NVIDIA CUDA' : 'CPU'} runtime…`
      : 'Preparing the download…';

  return <section className="workspace-card preferences settings-card bandit-setup" aria-labelledby="mdx-heading">
    <div className="bandit-heading">
      <span className="model-icon" aria-hidden="true"><Layers size={20}/></span>
      <div><h2 id="mdx-heading">MDX-Net offline setup</h2><p>Download a vocal-removal model to keep music and effects in the dub.</p></div>
      {status && <span className={ready ? 'complete-badge' : 'bandit-status'}>{pending === 'install' ? 'Setting up' : ready ? 'Ready offline' : 'Setup needed'}</span>}
    </div>
    <div className="bandit-controls">
      <label>Local model
        <select value={model} disabled={locked} onChange={event => { setModel(event.target.value as MdxModel); setError(''); }}>
          {Object.entries(mdxModels).map(([id, name]) => <option key={id} value={id}>
            {name}{id === 'kim_vocal2' ? ' · Recommended' : ''}{status?.models.some(item => item.model === id && item.installed) ? ' · Downloaded' : ''}
          </option>)}
        </select>
      </label>
      {status?.cuda_supported && <label>Processing device
        <select value={status.device} disabled={locked} onChange={event => {
          const device = event.target.value as BanditDevice;
          void updateStatus('device', () => api.mdxDevice(device));
        }}>
          <option value="cpu">CPU</option><option value="cuda">NVIDIA GPU (CUDA)</option>
        </select>
      </label>}
    </div>
    {selected && <p className="bandit-note">{selected.installed ? 'Model downloaded.' : `${Math.round(selected.bytes / 1_000_000)} MB model download.`} {status?.runtime_installed
      ? 'The shared runtime is installed.'
      : status?.device === 'cuda' ? 'CUDA setup needs several GB of disk space and an NVIDIA driver.' : 'The app also installs the shared CPU runtime.'}</p>}
    {pending === 'install' && <div className="bandit-progress">
      <p role="status"><LoaderCircle className="spin" size={16}/>{message}</p>
      {downloading && <progress aria-label="MDX-Net model download" value={downloading.downloaded} max={downloading.total}/>}
    </div>}
    {error && <div className="error bandit-error" role="alert">{error}</div>}
    <div className="bandit-actions">
      {ready ? <span className="bandit-ready"><Check size={17}/> Model and runtime installed</span>
        : status ? <button className="button primary" disabled={locked} onClick={() => void updateStatus('install', () => api.installMdx(model, setProgress))}>
          <Download size={17}/> {pending === 'install' ? 'Setting up…' : selected?.installed ? 'Install runtime' : 'Download model'}
        </button> : error
          ? <button className="button secondary" disabled={locked} onClick={() => void updateStatus('loading', api.mdxStatus)}>Check setup again</button>
          : <p role="status">{busy ? 'Setup is available after the current job finishes.' : 'Checking local setup…'}</p>}
    </div>
  </section>;
}
