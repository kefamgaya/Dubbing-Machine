import { useEffect, useState } from 'react';
import { isTauri } from '@tauri-apps/api/core';
import { open } from '@tauri-apps/plugin-dialog';
import { Check, FolderOpen, Pause, Play, RotateCcw } from 'lucide-react';
import { api, title, type BatchInput, type BatchSnapshot, type Summary } from './api';

export function useBatchDubbing() {
  const [snapshot, setSnapshot] = useState<BatchSnapshot>();
  const [pending, setPending] = useState<'prepare' | 'run'>();
  const [error, setError] = useState('');
  const running = pending === 'run' || !!snapshot?.running;

  useEffect(() => {
    if (!isTauri()) return;
    let active = true;
    let checking = false;
    async function read() {
      if (checking) return;
      checking = true;
      try {
        const value = await api.batchStatus();
        if (active) setSnapshot(value);
      } catch (failure) {
        if (active) setError(String(failure));
      } finally {
        checking = false;
      }
    }
    void read();
    const timer = running ? window.setInterval(() => void read(), 1100) : undefined;
    return () => { active = false; window.clearInterval(timer); };
  }, [running]);

  async function prepare(input: BatchInput) {
    setPending('prepare');
    setError('');
    try {
      setSnapshot(await api.prepareBatch(input));
      return true;
    } catch (failure) {
      setError(String(failure));
      return false;
    } finally {
      setPending(undefined);
    }
  }

  async function run(retryFailed: boolean) {
    setPending('run');
    setError('');
    try {
      setSnapshot(await api.runBatch(retryFailed));
    } catch (failure) {
      setError(String(failure));
    } finally {
      setPending(undefined);
    }
  }

  async function pause() {
    try {
      await api.pauseBatch();
      setSnapshot(previous => previous ? { ...previous, pausing: true } : previous);
    } catch (failure) {
      setError(String(failure));
    }
  }

  return { snapshot, pending, running, error, prepare, run, pause, setError };
}

export function BatchDubbing({ batch, folder, projects, openProject, onPrepared }: {
  batch: ReturnType<typeof useBatchDubbing>; folder: string | null; projects: Summary[];
  openProject: (id: string) => void; onPrepared: () => void;
}) {
  const queue = batch.snapshot?.queue;
  const items = queue?.items ?? [];
  const complete = items.filter(item => item.status === 'complete').length;
  const failed = items.filter(item => item.status === 'failed').length;
  const remaining = items.length - complete - failed;
  const pausing = !!batch.snapshot?.pausing;
  const canChoose = !batch.running && batch.pending !== 'prepare';

  async function prepare(input: BatchInput) {
    if (await batch.prepare(input)) onPrepared();
  }

  async function chooseFiles() {
    try {
      const path = await open({ directory: true, multiple: false, title: 'Choose a folder of videos' });
      if (typeof path === 'string') await prepare({ kind: 'files', path });
    } catch (failure) {
      batch.setError(String(failure));
    }
  }

  return <div className="batch-panel form">
    <p>Choose a folder and Dubbing Machine will run the full workflow on one video at a time.</p>
    <div className="batch-actions">
      <button type="button" className="button secondary" disabled={!canChoose} onClick={() => void chooseFiles()}><FolderOpen size={17}/> {queue ? 'Choose another video folder' : 'Choose video folder'}</button>
      {folder && <button type="button" className="button secondary" disabled={!canChoose} onClick={() => void prepare({ kind: 'projects', folder })}>Queue this project folder</button>}
    </div>
    {batch.pending === 'prepare' && <p role="status">Reading folder…</p>}
    {batch.error && <p className="error" role="alert">{batch.error}</p>}
    {queue && <>
      <div className="batch-summary">
        <div><strong>{queue.label}</strong><p>{queue.languages ? `${queue.languages[0] === 'auto' ? 'Auto-detect' : queue.languages[0]} → ${queue.languages[1]}` : 'Uses each project’s language settings'}</p></div>
        <span role="status">{complete} of {items.length} complete{failed > 0 ? ` · ${failed} failed` : ''}</span>
      </div>
      <progress aria-label="Batch items processed" value={complete + failed} max={items.length}/>
      <ol className="batch-list">
        {items.map((item, index) => {
          const project = projects.find(project => project.id === item.project_id);
          const status = item.status === 'complete' ? 'Complete' : item.status === 'failed' ? 'Needs attention'
            : item.status === 'processing' && batch.running ? project ? title[project.progress.stage] : 'Importing video' : 'Queued';
          return <li key={`${queue.id}-${index}`}>
            <div><strong>{item.name}</strong><small>{status}</small>
              {item.error && <details><summary>Error details</summary><p>{item.error}</p></details>}</div>
            {project && <button className="text-button" onClick={() => openProject(project.id)}>Open project</button>}
            {item.status === 'complete' && <Check size={17} aria-hidden="true"/>}
          </li>;
        })}
      </ol>
      <div className="batch-actions">
        {batch.running ? <button className="button secondary" disabled={pausing || !batch.snapshot?.running} onClick={() => void batch.pause()}>
          <Pause size={17}/> {pausing ? 'Pausing after current video…' : 'Pause after current video'}
        </button> : remaining > 0 ? <button className="button primary" disabled={!canChoose} onClick={() => void batch.run(false)}>
          <Play size={17}/> {complete || failed || items.some(item => item.status === 'processing') ? 'Resume batch' : 'Start batch'}
        </button> : failed > 0 ? <button className="button primary" disabled={!canChoose} onClick={() => void batch.run(true)}>
          <RotateCcw size={17}/> Retry failed videos
        </button> : null}
      </div>
      {canChoose && remaining > 0 && <p className="batch-note">Choosing another folder replaces the queue. Imported projects stay in your library.</p>}
    </>}
  </div>;
}
