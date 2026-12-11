import { useEffect, useRef, useState, type ComponentType } from 'react';
import { AlertTriangle, AudioLines, Check, Clapperboard, Languages, Layers, LoaderCircle, Mic, Play, RotateCcw } from 'lucide-react';
import { providerName, title, type Action, type Detail, type Progress, type Stage } from './api';

type StepId = 'separate' | 'transcribe' | 'translate' | 'voices' | 'render';
type StepState = 'done' | 'active' | 'error' | 'ready' | 'waiting';

const steps: { id: StepId; label: string; description: string; icon: ComponentType<{ size?: number }> }[] = [
  { id: 'separate', label: 'Separate vocals', description: 'Split the voices from the music and effects', icon: Layers },
  { id: 'transcribe', label: 'Transcribe', description: 'Timed dialogue and speakers from the original audio', icon: AudioLines },
  { id: 'translate', label: 'Translate', description: 'Adapt every line to the target language', icon: Languages },
  { id: 'voices', label: 'Generate voices', description: 'New voices for each line and speaker', icon: Mic },
  { id: 'render', label: 'Render video', description: 'Mix the new voices and export the video', icon: Clapperboard },
];

const stepOfStage: Partial<Record<Stage, StepId>> = {
  preparing_soundtrack: 'separate', separating_soundtrack: 'separate', soundtrack_ready: 'separate',
  preparing_separator: 'separate', separating_audio: 'separate',
  extracting: 'transcribe', transcribing: 'transcribe', transcript_ready: 'transcribe',
  translating: 'translate', translation_ready: 'translate',
  synthesizing: 'voices', rendering: 'render', complete: 'render',
};

const units: Partial<Record<Stage, string>> = {
  transcribing: 'audio chunks', translating: 'lines', synthesizing: 'voice lines', rendering: 'clips',
};

function span(ms: number) {
  const seconds = Math.max(1, Math.round(ms / 1000));
  if (seconds < 60) return `${seconds} s`;
  const minutes = Math.round(seconds / 60);
  if (minutes < 60) return `${minutes} min`;
  return `${Math.floor(minutes / 60)} h ${minutes % 60} min`;
}

function amount({ stage, completed, total }: Progress) {
  if (!total) return null;
  if (stage === 'preparing_soundtrack' || stage === 'preparing_separator') {
    return `${Math.floor(completed / 1_000_000)} of ${Math.round(total / 1_000_000)} MB`;
  }
  if (stage === 'separating_soundtrack' || stage === 'separating_audio') {
    return total > 10_000 ? null : `Part ${Math.min(completed + 1, total)} of ${total}`;
  }
  const unit = units[stage];
  return unit ? `${completed} of ${total} ${unit}` : null;
}

/** Elapsed time and a remaining-time estimate for the running stage. */
function useStageClock(progress: Progress, busy: boolean) {
  const [now, setNow] = useState(() => Date.now());
  const start = useRef<{ stage: Stage; total: number; completed: number; at: number } | null>(null);
  const { stage, completed, total } = progress;
  if (!busy) start.current = null;
  else if (!start.current || start.current.stage !== stage || start.current.total !== total || completed < start.current.completed) {
    start.current = { stage, total, completed, at: Date.now() };
  }
  useEffect(() => {
    if (!busy) return;
    const timer = window.setInterval(() => setNow(Date.now()), 1000);
    return () => window.clearInterval(timer);
  }, [busy]);
  if (!start.current) return { elapsed: 0, remaining: null as number | null };
  const elapsed = Math.max(0, now - start.current.at);
  const done = completed - start.current.completed;
  const remaining = total > 0 && done > 0 && elapsed > 4000 ? elapsed * (total - completed) / done : null;
  return { elapsed, remaining };
}

export function PipelineSteps({ detail, busy, locked, manual, run, retry }: {
  detail: Detail;
  busy: boolean;
  locked: boolean;
  manual: boolean;
  run: (action: Action) => void;
  retry: Action;
}) {
  const { summary, transcript, translation_ready: translated } = detail;
  const { progress } = summary;
  const clock = useStageClock(progress, busy);
  const current = stepOfStage[progress.stage];
  const audioReady = detail.soundtrack !== 'automatic';
  const voicesReady = transcript !== null && translated && transcript.every(line => detail.clips[line.id]?.speed != null);
  const done: Record<StepId, boolean> = {
    separate: audioReady,
    transcribe: transcript !== null,
    translate: translated,
    voices: voicesReady,
    render: progress.stage === 'complete' && !!detail.export,
  };
  const ready: Record<StepId, boolean> = {
    separate: true,
    transcribe: true,
    translate: transcript !== null,
    voices: translated,
    render: voicesReady,
  };
  const percent = progress.total ? Math.min(100, Math.round(progress.completed * 100 / progress.total)) : null;
  const wait = busy ? progress.rate_limit : null;
  const retrySeconds = wait ? Math.max(0, Math.ceil((wait.retry_at_ms - Date.now()) / 1000)) : 0;

  function state(id: StepId): StepState {
    if (busy && current === id && !(id === 'render' && progress.stage === 'complete')) return 'active';
    if (!busy && progress.last_error && current === id) return 'error';
    if (done[id]) return 'done';
    return ready[id] ? 'ready' : 'waiting';
  }

  function stepAction(id: StepId): { action: Action; label: string } | null {
    if (!manual) return null;
    switch (id) {
      case 'separate': return done.separate ? null : { action: 'separate', label: 'Run' };
      case 'transcribe': return { action: 'transcribe', label: done.transcribe ? 'Run again' : 'Run' };
      case 'translate': return { action: 'translate', label: done.translate ? 'Run again' : 'Run' };
      case 'voices': return { action: 'dub', label: done.render ? 'Dub again' : 'Dub & render' };
      case 'render': return detail.can_render_saved ? { action: 'render', label: 'Re-render' } : null;
    }
  }

  const visibleSteps = detail.soundtrack_mode === 'dub_only' ? steps.filter(step => step.id !== 'separate') : steps;
  const completedSteps = visibleSteps.filter(step => done[step.id]).length;
  return <div className="pipeline">
    <div className="pipeline-summary">
      <span>{busy ? title[progress.stage] : completedSteps === visibleSteps.length ? 'All steps complete' : `${completedSteps} of ${visibleSteps.length} steps complete`}</span>
      {busy && clock.elapsed > 0 && <span>{span(clock.elapsed)} elapsed</span>}
    </div>
    <ol className="pipeline-steps">
      {visibleSteps.map((step, index) => {
        const value = state(step.id);
        const action = stepAction(step.id);
        const Icon = step.icon;
        const count = value === 'active' ? amount(progress) : null;
        return <li key={step.id} className={`pipeline-step is-${value}`} aria-current={value === 'active' ? 'step' : undefined}>
          <span className="step-marker" aria-hidden="true">
            {value === 'done' ? <Check size={15} strokeWidth={3}/> : value === 'active' ? <LoaderCircle className="spin" size={16}/>
              : value === 'error' ? <AlertTriangle size={15}/> : index + 1}
          </span>
          <div className="step-body">
            <div className="step-heading">
              <strong><Icon size={15}/> {step.label}</strong>
              <span className="step-state">{value === 'done' ? 'Done' : value === 'active' ? (percent !== null ? `${percent}%` : 'Working') : value === 'error' ? 'Stopped' : value === 'ready' ? 'Ready' : 'Waiting'}</span>
            </div>
            {value === 'active' ? <>
              <p className="step-detail">{wait
                ? `${providerName[wait.provider]} rate limit · retry ${wait.attempt}/${wait.max_retries}${retrySeconds ? ` in ${retrySeconds} s` : ' now'}`
                : progress.detail ?? title[progress.stage]}</p>
              <div className={`step-bar ${percent === null ? 'is-indeterminate' : ''}`} role="progressbar" aria-label={step.label}
                aria-valuemin={0} aria-valuemax={100} aria-valuenow={percent ?? undefined}><i style={percent === null ? undefined : { width: `${percent}%` }}/></div>
              <p className="step-meta">{[count, clock.remaining !== null ? `about ${span(clock.remaining)} left` : null].filter(Boolean).join(' · ') || 'Starting…'}</p>
            </> : value === 'error' ? <>
              <p className="step-error" role="alert">{(progress.last_error ?? '').split('\n')[0].slice(0, 220)}</p>
              {(progress.last_error ?? '').length > 220 && <details className="step-details"><summary>Error details</summary><p>{progress.last_error}</p></details>}
            </> : <p className="step-description">{step.description}</p>}
          </div>
          {value === 'error' ? <button type="button" className="button secondary step-run" disabled={locked} onClick={() => run(retry)}><RotateCcw size={15}/> Retry</button>
            : action && value !== 'active' && <button type="button" className={`button ${value === 'ready' ? 'primary' : 'secondary'} step-run`}
              disabled={locked || !ready[step.id]} onClick={() => run(action.action)}><Play size={14}/> {action.label}</button>}
        </li>;
      })}
    </ol>
  </div>;
}
