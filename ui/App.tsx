import { useCallback, useEffect, useMemo, useRef, useState, type FormEvent, type ReactNode } from 'react';
import { isTauri } from '@tauri-apps/api/core';
import { getCurrentWebview } from '@tauri-apps/api/webview';
import { getCurrentWindow } from '@tauri-apps/api/window';
import { open, save } from '@tauri-apps/plugin-dialog';
import {
  ArrowDownToLine, ArrowLeft, ArrowRight, AudioLines, Captions, Check, Clapperboard,
  Copy, Crown, Folder, FolderOpen, FolderPlus, House, Layers, Languages, ListOrdered, LoaderCircle, Mic, Minus,
  Moon, MoreHorizontal, Pause, Play, Plus, Search, Settings2, Square, Sun, Trash2, Upload, Video, Volume2, X, Zap,
} from 'lucide-react';
import { ModelFields, recommendedModels, SeparatorPicker } from './Models';
import { BanditSettings, useBanditSetup } from './BanditSettings';
import { MdxSettings } from './MdxSettings';
import { BatchDubbing, useBatchDubbing } from './BatchDubbing';
import { SystemUsage } from './SystemUsage';
import { Monitor, type MonitorController, type MonitorRequest, type Source } from './Monitor';
import { Timeline, createClock } from './Timeline';
import { PipelineSteps } from './Pipeline';
import { LineEditor, DriveSpace } from './LineEditor';
import { api, asset, duration, providerName, separatorName, title, usd, type Action, type Appearance, type DeletedProject, type Detail, type ImportRequest, type MdxModel, type Mode, type ModelConfig, type Preferences, type Provider, type SeparationModel, type SoundtrackMode, type Summary, type UpdateStatus } from './api';

const logo = new URL('./logo.png', import.meta.url).href;

type Page = 'Home' | 'Projects' | 'Voices' | 'Presets' | 'Settings';
const nav = [{ name: 'Home', icon: House }, { name: 'Projects', icon: Folder }, { name: 'Voices', icon: Mic }, { name: 'Presets', icon: Layers }, { name: 'Settings', icon: Settings2 }] as const;
const guide = [
  { icon: Layers, title: 'Separate Vocals', description: 'Split the voices from the music and effects' },
  { icon: AudioLines, title: 'Transcribe', description: 'Convert the original speech to timed text' },
  { icon: Languages, title: 'Translate', description: 'Turn the transcript into natural Swahili' },
  { icon: Mic, title: 'Generate Voices', description: 'Create realistic Swahili voices (multi-speaker)' },
  { icon: Clapperboard, title: 'Export', description: 'Get your dubbed video' },
];
const wave = [3, 4, 14, 20, 30, 23, 12, 24, 36, 45, 57, 39, 28, 17, 10, 4, 3];
const voices = ['Kore', 'Puck', 'Zephyr', 'Aoede', 'Charon', 'Fenrir', 'Leda', 'Orus', 'Sulafat', 'Vindemiatrix'];

function WindowBar({ appearance, savingAppearance, changeAppearance }: {
  appearance: Appearance;
  savingAppearance: boolean;
  changeAppearance: (value: Appearance) => void;
}) {
  const nextAppearance = appearance === 'light' ? 'dark' : 'light';
  const switchLabel = `Switch to ${nextAppearance} mode`;
  return <header className="window-bar" data-tauri-drag-region>
    <div className="brand" data-tauri-drag-region><img className="brand-icon" src={logo} alt=""/>Dubbing Machine</div>
    <div className="window-actions">
      <button aria-label={switchLabel} title={switchLabel} disabled={savingAppearance} onClick={() => changeAppearance(nextAppearance)}>
        {nextAppearance === 'dark' ? <Moon size={19}/> : <Sun size={19}/>}
      </button>
      <button aria-label="Minimize window" onClick={() => isTauri() && void getCurrentWindow().minimize()}><Minus size={20}/></button>
      <button aria-label="Maximize or restore window" onClick={() => isTauri() && void getCurrentWindow().toggleMaximize()}><Square size={17}/></button>
      <button className="close-window" aria-label="Close window" onClick={() => isTauri() && void getCurrentWindow().close()}><X size={23}/></button>
    </div>
  </header>;
}

function ModeSwitch({ mode, change, disabled }: { mode: Mode; change: (mode: Mode) => void; disabled?: boolean }) {
  return <div className="mode-switch" aria-label="Dubbing workflow">
    <button type="button" disabled={disabled} aria-pressed={mode === 'automatic'} onClick={() => change('automatic')}><Zap size={15}/> Automatic</button>
    <button type="button" disabled={disabled} aria-pressed={mode === 'manual'} onClick={() => change('manual')}><ListOrdered size={16}/> Step by step</button>
  </div>;
}

function ProjectThumb({ item }: { item: Summary }) {
  return <div className="project-thumb">
    {item.thumbnail ? <img src={asset(item.thumbnail)} alt=""/> : <Video size={24}/>}
    <span>{duration(item.duration_ms)}</span>
  </div>;
}

function ProjectRows({ projects, go, more, jobs }: { projects: Summary[]; go: (id: string) => void; more: (item: Summary) => void; jobs: Record<string, Action> }) {
  return <div className="project-rows">
    {projects.map(item => {
      const { progress } = item;
      const running = !!jobs[item.id];
      const percent = Math.round(progress.total ? progress.completed * 100 / progress.total : 0);
      return <div className="project-row" key={item.id}>
        <button className="project-main" onClick={() => go(item.id)}>
          <ProjectThumb item={item}/>
          <span className="project-description">
            <strong>{item.name}</strong>
            <span>{progress.last_error ? 'Needs attention' : progress.stage === 'complete' ? `Dubbed · ${new Date(item.updated_at * 1000).toLocaleDateString()}` : running ? `${title[progress.stage]}… ${percent}%` : title[progress.stage]}</span>
            {running && <span className="thin-progress"><i style={{ width: `${percent}%` }}/></span>}
          </span>
        </button>
        {item.cost.stages && Object.values(item.cost.stages).some(stage => stage.requests > 0) &&
          <span className="row-cost" title="Recorded API cost">{item.cost.unknown_requests > 0 ? 'From ' : ''}{usd(item.cost.recorded_subtotal_usd)}</span>}
        {progress.stage === 'complete' && <span className="complete-badge">Completed</span>}
        <button className="icon-button" aria-label={`Actions for ${item.name}`} title="Project actions" onClick={() => more(item)}><MoreHorizontal size={21}/></button>
      </div>;
    })}
  </div>;
}

function Home({ choose, projects, go, all, more, dragging, jobs }: {
  choose: () => void; projects: Summary[]; go: (id: string) => void; all: () => void;
  more: (item: Summary) => void; dragging: boolean; jobs: Record<string, Action>;
}) {
  return <main className="home">
    <section className="hero">
      <div className="hero-copy">
        <h1>Turn Any Video into<br/>Swahili Dubbing</h1>
        <p>Separate Vocals <span>·</span> Transcribe <span>·</span> Translate <span>·</span> Dub <span>·</span> Export</p>
      </div>
      <div className="hero-art" aria-hidden="true">
        <div className="clapper"><div/><span><Play size={40} fill="currentColor" strokeWidth={1}/></span></div>
        <div className="hero-audio"><div className="translate-mark">A<span>文</span></div><div className="wave">{wave.map((height, index) => <i key={index} style={{ height, opacity: index > 1 && index < 7 ? .25 + index / 18 : 1 }}/>)}</div></div>
      </div>
    </section>
    <div className="home-grid">
      <div>
        <section className={`import-panel ${dragging ? 'is-dragging' : ''}`} aria-label="Import video">
          <div className="upload-glyph"><Upload size={31}/></div>
          <h2>Import Video</h2>
          <p>{dragging ? 'Drop your video to import it' : 'Drag and drop a video file or click to browse'}</p>
          <button className="button primary choose" onClick={choose}><Folder size={20} fill="currentColor"/> Choose File</button>
          <small>Supports MP4, MOV, MKV, AVI</small>
        </section>
        <section className="recent">
          <div className="section-title"><h2>Recent Projects</h2><button className="text-button" onClick={all}>See All <ArrowRight size={17}/></button></div>
          {projects.length ? <ProjectRows projects={projects.slice(0, 3)} go={go} more={more} jobs={jobs}/> :
            <div className="empty-row"><FolderOpen size={24}/><span>Your recent projects will appear here.</span></div>}
        </section>
      </div>
      <section className="guide">
        <h2>How It Works</h2>
        <ol>{guide.map(({ icon: Icon, title: heading, description }, index) =>
          <li key={heading}><span className="guide-number">{index + 1}</span><span className="guide-icon"><Icon size={27}/></span><span><strong>{heading}</strong><p>{description}</p></span></li>
        )}</ol>
      </section>
    </div>
  </main>;
}

function Modal({ title: heading, close, children }: { title: string; close: () => void; children: ReactNode }) {
  const ref = useRef<HTMLDialogElement>(null);
  useEffect(() => {
    const dialog = ref.current!;
    dialog.showModal();
    return () => dialog.close();
  }, []);
  return <dialog ref={ref} className="modal" onCancel={event => { event.preventDefault(); close(); }}>
    <div className="modal-title"><h2>{heading}</h2><button className="icon-button" aria-label="Close dialog" onClick={close}><X size={21}/></button></div>
    {children}
  </dialog>;
}

function FolderDialog({ close, create }: { close: () => void; create: (name: string) => Promise<void> }) {
  const [name, setName] = useState('');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  async function submit(event: FormEvent) {
    event.preventDefault();
    setBusy(true);
    setError('');
    try { await create(name.trim()); } catch (failure) { setError(String(failure)); } finally { setBusy(false); }
  }
  return <Modal title="New project folder" close={() => { if (!busy) close(); }}>
    <form className="form" onSubmit={submit}>
      <label>Folder name<input required autoFocus maxLength={80} value={name} onChange={event => setName(event.target.value)}/></label>
      {error && <p className="error" role="alert">{error}</p>}
      <div className="form-actions"><button type="button" className="button secondary" disabled={busy} onClick={close}>Cancel</button>
        <button className="button primary" disabled={busy || !name.trim()}>Create folder</button></div>
    </form>
  </Modal>;
}

function ProjectActions({ project, folders, running, close, onChanged, openCopy }: {
  project: Summary; folders: string[]; running: boolean; close: () => void; onChanged: () => void; openCopy: (id: string) => void;
}) {
  const [folder, setFolder] = useState(project.folder ?? '');
  const [pending, setPending] = useState('');
  const [confirmDelete, setConfirmDelete] = useState(false);
  const [error, setError] = useState('');
  async function act(label: string, action: () => Promise<void>) {
    setPending(label);
    setError('');
    try { await action(); close(); } catch (failure) { setError(String(failure)); } finally { setPending(''); }
  }
  return <Modal title={confirmDelete ? 'Delete project?' : project.name} close={() => { if (!pending) close(); }}>
    <div className="form">
      {confirmDelete ? <>
        <p>Move {project.name} to Recently deleted. You can restore the project from there.</p>
        <div className="form-actions">
          <button className="button secondary" disabled={!!pending} onClick={() => { setConfirmDelete(false); setError(''); }}>Cancel</button>
          <button className="button danger" disabled={!!pending || running} onClick={() => void act('delete', async () => { await api.deleteProject(project.id); onChanged(); })}>
            <Trash2 size={17}/> {pending === 'delete' ? 'Deleting…' : 'Delete project'}
          </button>
        </div>
      </> : <>
        <div className="project-action-buttons">
          <button className="button secondary" disabled={!!pending} onClick={() => void act('reveal', () => api.reveal(project.id))}><FolderOpen size={17}/> Show in folder</button>
          <button className="button secondary" disabled={!!pending || running} onClick={() => void act('duplicate', async () => {
            const id = await api.duplicate(project.id);
            onChanged();
            openCopy(id);
          })}><Copy size={17}/> {pending === 'duplicate' ? 'Duplicating…' : 'Duplicate'}</button>
        </div>
        {(folders.length > 0 || project.folder) && <div className="move-folder">
          <label>Project folder<select value={folder} disabled={!!pending || running} onChange={event => setFolder(event.target.value)}>
            <option value="">No folder</option>{folders.map(value => <option key={value} value={value}>{value}</option>)}
            {project.folder && !folders.includes(project.folder) && <option value={project.folder}>{project.folder}</option>}
          </select></label>
          <button className="button secondary" disabled={!!pending || running || folder === (project.folder ?? '')}
            onClick={() => void act('move', async () => { await api.moveToFolder(project.id, folder || null); onChanged(); })}>Move project</button>
        </div>}
        {running && <p>Editing actions are available after the current job finishes.</p>}
        <div className="form-actions"><button className="button danger-outline" disabled={!!pending || running} onClick={() => { setError(''); setConfirmDelete(true); }}><Trash2 size={17}/> Delete project</button></div>
      </>}
      {error && <p className="error" role="alert">{error}</p>}
    </div>
  </Modal>;
}

function SoundtrackPicker({ value, change, disabled }: {
  value: SoundtrackMode; change: (value: SoundtrackMode) => void; disabled?: boolean;
}) {
  return <label className="soundtrack-mode">Export audio
    <select value={value} disabled={disabled} onChange={event => change(event.target.value as SoundtrackMode)}>
      <option value="dub_only">Dub only · mute original audio</option>
      <option value="preserve">Dub + original music and effects</option>
    </select>
  </label>;
}

function ImportDialog({ request, folders, close, submit }: { request: ImportRequest; folders: string[]; close: () => void; submit: (value: ImportRequest) => Promise<void> }) {
  const [draft, setDraft] = useState(request);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState('');
  async function onSubmit(event: FormEvent) {
    event.preventDefault(); setLoading(true); setError('');
    try { await submit(draft); } catch (failure) { setError(String(failure)); } finally { setLoading(false); }
  }
  return <Modal title="Import video" close={() => { if (!loading) close(); }}>
    <form className="form" onSubmit={onSubmit}>
      <div className="file-label"><Video size={19}/><span>{draft.source.split(/[/\\]/).at(-1)}</span></div>
      <label>Project name<input required maxLength={80} value={draft.name} onChange={e => setDraft({ ...draft, name: e.target.value })}/></label>
      {folders.length > 0 && <label>Folder<select value={draft.folder ?? ''} onChange={event => setDraft({ ...draft, folder: event.target.value || null })}>
        <option value="">No folder</option>{folders.map(folder => <option key={folder} value={folder}>{folder}</option>)}
      </select></label>}
      <div className="form-grid"><label>Source language<input required value={draft.source_language} onChange={e => setDraft({ ...draft, source_language: e.target.value })}/></label>
      <label>Target language<input required value={draft.target_language} onChange={e => setDraft({ ...draft, target_language: e.target.value })}/></label></div>
      <SoundtrackPicker value={draft.soundtrack_mode} change={soundtrack_mode => setDraft({ ...draft, soundtrack_mode })} disabled={loading}/>
      <div className="field-label">Dubbing workflow<ModeSwitch mode={draft.workflow} change={workflow => setDraft({ ...draft, workflow })}/></div>
      {error && <div className="error" role="alert">{error}</div>}
      <div className="form-actions"><button type="button" className="button secondary" disabled={loading} onClick={close}>Cancel</button><button className="button primary" disabled={loading}>{loading ? <LoaderCircle size={19} className="spin"/> : <Plus size={19}/>} {loading ? 'Preparing video…' : 'Import video'}</button></div>
    </form>
  </Modal>;
}

function KeysDialog({ close }: { close: () => void }) {
  const [keys, setKeys] = useState([false, false, false, false]);
  const [error, setError] = useState('');
  const [busy, setBusy] = useState<Provider>();
  const [draft, setDraft] = useState<Record<Provider, string>>({ gemini: '', open_router: '', byteplus: '', assemblyai: '' });
  useEffect(() => { void api.keys().then(setKeys).catch(failure => setError(String(failure))); }, []);
  async function store(provider: Provider, index: number) {
    setBusy(provider); setError('');
    try {
      await api.key(provider, draft[provider]);
      setDraft(previous => ({ ...previous, [provider]: '' }));
      setKeys(previous => previous.map((saved, keyIndex) => saved || index === keyIndex));
    } catch (failure) { setError(String(failure)); } finally { setBusy(undefined); }
  }
  return <Modal title="API Keys" close={close}>
    <div className="form"><p>Keys are stored in your operating system’s credential store.</p>
      {(['gemini', 'open_router', 'byteplus', 'assemblyai'] as const).map((provider, index) => <form key={provider} className="key-row" onSubmit={e => { e.preventDefault(); void store(provider, index); }}>
        <label>{providerName[provider]} {keys[index] && <span className="complete-badge">Saved</span>}
          <input type="password" autoComplete="off" placeholder="Enter API key" required value={draft[provider]} onChange={e => setDraft({ ...draft, [provider]: e.target.value })}/>
        </label>
        <button className="button secondary" disabled={busy !== undefined}>{busy === provider ? 'Saving…' : 'Save key'}</button>
      </form>)}
      {error && <div className="error" role="alert">{error}</div>}
    </div>
  </Modal>;
}

function CostPanel({ item }: { item: Summary }) {
  const cost = item.cost;
  const requests = Object.values(cost.stages).reduce((count, stage) => count + stage.requests, 0);
  return <section className="workspace-card cost-panel">
    <div className="card-title"><h2>API Cost</h2><span>USD</span></div>
    <strong className="cost-total">{cost.unknown_requests > 0 ? 'From ' : ''}{usd(cost.recorded_subtotal_usd)}</strong>
    <p>{requests ? 'Recorded cost for this video' : 'No API calls yet'}</p>
    <dl>{[['separation', 'Audio separation'], ['transcription', 'Transcription'], ['translation', 'Translation'], ['dubbing', 'Dubbing'], ['unclassified', 'Earlier requests']].map(([key, label]) => {
      const stage = cost.stages[key];
      if (!stage) return null;
      return <div key={key}><dt>{label}</dt><dd>{stage.unknown_requests ? 'From ' : ''}{usd(stage.reported_usd + stage.estimated_usd)}</dd></div>;
    })}</dl>
    {!!requests && <div className="cost-notes"><span>Reported {usd(cost.reported_usd)}</span><span>Estimated {usd(cost.estimated_usd)}</span></div>}
    {cost.unknown_requests > 0 && <small>{cost.unknown_requests} request(s) without pricing data.</small>}
  </section>;
}

function ProjectModels({ detail, close, saveModels }: { detail: Detail; close: () => void; saveModels: (models: ModelConfig | null) => Promise<Detail> }) {
  const [draft, setDraft] = useState(detail.models);
  const [pending, setPending] = useState(false);
  const [error, setError] = useState('');
  async function store(models: ModelConfig | null) {
    setPending(true); setError('');
    try { await saveModels(models); close(); } catch (failure) { setError(String(failure)); } finally { setPending(false); }
  }
  return <Modal title="Models for this video" close={() => { if (!pending) close(); }}>
    <form className="form" onSubmit={e => { e.preventDefault(); void store(draft); }}>
      <ModelFields value={draft} change={setDraft}/>
      <p>New work uses these selections. Enable refresh in the workflow to update saved dialogue.</p>
      {error && <div className="error" role="alert">{error}</div>}
      <div className="form-actions split-actions">
        {detail.model_override && <button type="button" className="text-button" disabled={pending} onClick={() => void store(null)}>Use Settings defaults</button>}
        <button className="button primary" disabled={pending}><Check size={17}/> Apply to video</button>
      </div>
    </form>
  </Modal>;
}

const soundtrackCopy: Record<Detail['soundtrack'], string> = {
  automatic: 'Splits the original voices from the music and effects on this device.',
  separated: 'Voices are split from the music and effects. After transcription, only speech in dialogue lines is replaced.',
  provided: 'Your music-and-effects track plays under the new voices.',
  original: 'No dialogue was found, so the original audio is kept.',
  dub_only: 'The export plays the new voices and any music you add.',
};

function Workspace({ detail, busy, back, run, regenerate, setMode, update, reveal, exportVideo, openSoundtrackSettings, openKeys }: {
  detail: Detail; busy?: Action; back: () => void; run: (action: Action, refresh: boolean) => void; setMode: (mode: Mode) => void;
  update: (action: Promise<Detail>) => Promise<void>; reveal: () => void; exportVideo: () => void;
  regenerate: (id: number) => void;
  openSoundtrackSettings: () => void;
  openKeys: () => void;
}) {
  const [tab, setTab] = useState<'Transcript' | 'Translation' | 'Voices'>('Transcript');
  const [editing, setEditing] = useState<number>();
  const [clipError, setClipError] = useState('');
  const previewToken = useRef(0);
  const [source, setSource] = useState<Source>('original');
  const [request, setRequest] = useState<MonitorRequest | null>(null);
  const [currentLine, setCurrentLine] = useState<number>();
  const [playingClip, setPlayingClip] = useState<number>();
  const [monitorPlaying, setMonitorPlaying] = useState(false);
  const lastMs = useRef(0);
  const clock = useMemo(createClock, []);
  const controller = useRef<MonitorController | null>(null);
  const [models, setModels] = useState(false);
  const [refresh, setRefresh] = useState(false);
  const [savingSeparator, setSavingSeparator] = useState(false);
  const [savingSoundtrack, setSavingSoundtrack] = useState(false);
  const [soundtrackFailure, setSoundtrackFailure] = useState('');
  const nonce = useRef(0);
  const clip = useRef<HTMLAudioElement | null>(null);
  const list = useRef<HTMLDivElement>(null);
  const { summary, transcript, translations } = detail;
  const { progress } = summary;
  const soundtrackStage = ['preparing_soundtrack', 'separating_soundtrack', 'preparing_separator', 'separating_audio'].includes(progress.stage);
  const usesSeedAudio = detail.models.separation_model === 'seed_audio';
  const usesBandit = detail.models.separation_model === 'bandit';
  const workflowLocked = !!busy || savingSeparator || savingSoundtrack;
  const dubOnly = detail.soundtrack_mode === 'dub_only';
  const soundtrackError = !busy && soundtrackStage ? progress.last_error : null;
  const seedCopyrightFlag = usesSeedAudio && !!soundtrackError
    && soundtrackError.includes('[OutputAudioSensitiveContentDetected.PolicyViolation]');
  const manual = summary.workflow === 'manual';
  const retry: Action = dubOnly && progress.stage === 'rendering' && detail.can_render_saved ? 'render'
    : soundtrackError && detail.can_render_saved ? 'render' : manual
    ? ({ preparing_soundtrack: 'separate', separating_soundtrack: 'separate', extracting: 'transcribe', transcribing: 'transcribe',
      translating: 'translate', synthesizing: 'dub', rendering: 'dub', preparing_separator: 'dub', separating_audio: 'dub' } as Partial<Record<string, Action>>)[progress.stage] ?? 'automatic'
    : 'automatic';
  const percent = progress.total ? Math.round(progress.completed * 100 / progress.total) : null;
  const speakers = Array.from(new Set(transcript?.map(line => line.speaker)));
  const currentTranslations = useMemo(() => new Set(detail.current_translations), [detail.current_translations]);
  const separator = separatorName[detail.models.separation_model];

  const command = (value: Omit<MonitorRequest, 'nonce'>) => setRequest({ ...value, nonce: ++nonce.current });
  function listen(layer: Source) {
    stopClip();
    if (source === layer && monitorPlaying) { command({ pause: true }); return; }
    setSource(layer);
    command({ play: true });
  }
  function stopClip() {
    previewToken.current++;
    clip.current?.pause();
    setPlayingClip(undefined);
  }
  async function playClip(id: number) {
    if (playingClip === id) { stopClip(); return; }
    if (detail.clips[id]?.speed == null || busy) return;
    stopClip();
    setClipError('');
    const token = previewToken.current;
    command({ pause: true });
    setPlayingClip(id);
    try {
      const url = await api.previewLine(summary.id, id);
      if (previewToken.current !== token) return;
      const audio = new Audio(url);
      clip.current = audio;
      audio.onended = () => { if (previewToken.current === token) setPlayingClip(undefined); };
      await audio.play();
    } catch (error) {
      if (previewToken.current === token) { setClipError(String(error)); setPlayingClip(undefined); }
    }
  }
  useEffect(() => () => { previewToken.current++; clip.current?.pause(); }, []);
  // eslint-disable-next-line react-hooks/exhaustive-deps
  useEffect(() => onTime(lastMs.current), [transcript]);
  function seekTo(ms: number) {
    if (controller.current) controller.current.seek(ms);
    else command({ ms });
  }
  function onTime(ms: number) {
    lastMs.current = ms;
    clock.set(ms);
    const line = transcript?.find(entry => ms >= entry.start_ms && ms < entry.end_ms)?.id;
    setCurrentLine(previous => previous === line ? previous : line);
  }
  useEffect(() => {
    const container = list.current;
    const row = currentLine === undefined || editing !== undefined ? null : container?.querySelector<HTMLElement>(`[data-line="${currentLine}"]`);
    if (!container || !row) return;
    if (row.offsetTop < container.scrollTop || row.offsetTop + row.offsetHeight > container.scrollTop + container.clientHeight) {
      container.scrollTo({ top: Math.max(0, row.offsetTop - 12), behavior: 'smooth' });
    }
  }, [currentLine, editing]);
  async function chooseSeparator(model: SeparationModel) {
    setSavingSeparator(true);
    try { await update(api.separator(summary.id, model)); } finally { setSavingSeparator(false); }
  }
  async function changeSoundtrack(mode: SoundtrackMode) {
    setSavingSoundtrack(true);
    setSoundtrackFailure('');
    try {
      const saved = await api.soundtrackMode(summary.id, mode);
      await update(Promise.resolve(saved));
    }
    catch (error) { setSoundtrackFailure(String(error)); }
    finally { setSavingSoundtrack(false); }
  }
  async function changeMusic(remove = false) {
    setSavingSoundtrack(true);
    setSoundtrackFailure('');
    try {
      const source = remove ? null : await open({ title: 'Choose background music',
        filters: [{ name: 'Audio', extensions: ['mp3', 'wav', 'm4a', 'aac', 'flac', 'ogg', 'opus', 'aiff', 'aif', 'wma'] }] });
      if (!remove && typeof source !== 'string') return;
      const saved = await api.backgroundMusic(summary.id, source);
      await update(Promise.resolve(saved));
    } catch (error) { setSoundtrackFailure(String(error)); }
    finally { setSavingSoundtrack(false); }
  }
  const refreshable = (action: Action) => action === 'automatic' || action === 'transcribe' || action === 'translate';

  return <main className="workspace editor">
    <header className="editor-header">
      <button className="text-button back" onClick={back}><ArrowLeft size={16}/> Projects</button>
      <div className="editor-title">
        <h1 title={summary.name}>{summary.name}</h1>
        <p>{summary.source_language === 'auto' ? 'Auto-detect' : summary.source_language} <ArrowRight size={12}/> {summary.target_language} <span>·</span> {duration(summary.duration_ms)}</p>
      </div>
      {busy && <span className="heading-status" role="status"><LoaderCircle className="spin" size={13}/> {title[progress.stage]}{percent !== null ? ` · ${percent}%` : ''}</span>}
      <div className="heading-actions">
        <button className="button secondary" onClick={reveal}><FolderOpen size={16}/> Folder</button>
        <button className="button primary" onClick={exportVideo} disabled={!detail.export || workflowLocked || progress.stage !== 'complete'}><ArrowDownToLine size={16}/> Export MP4</button>
      </div>
    </header>
    <div className="editor-panels">
      <section className="panel dialogue" aria-label="Dialogue">
        <div className="editor-tabs">{(['Transcript', 'Translation', 'Voices'] as const).map(name => <button key={name} aria-pressed={tab === name} onClick={() => { setTab(name); setEditing(undefined); }}>{name === 'Voices' ? <Mic size={15}/> : name === 'Transcript' ? <Captions size={15}/> : <Languages size={15}/>} {name}</button>)}</div>
        {tab === 'Voices' ? <div className="dialogue-body">{speakers.length ? <>
          <p className="casting-note">Dubbing Machine matches a voice to each speaker during transcription. You can override any match.</p>
          {speakers.map(speaker => {
            const match = detail.voices[speaker];
            const selected = match?.voice ?? detail.default_voice;
            const profile = match?.profile === 'masculine' ? 'Masculine voice' : match?.profile === 'feminine' ? 'Feminine voice' : 'Voice profile unclear';
            return <div className="voice-row" key={speaker}>
              <span className="speaker-preview"><Mic size={18}/><span><strong>{speaker}</strong><small>{profile} · {match?.source === 'manual' ? 'Manual override' : match?.source === 'automatic' ? 'Auto assigned' : 'Default voice'}</small></span></span>
              <div className="casting-controls">
              {speakers.length > 1 && <label>Same speaker as
                <select aria-label={`Same speaker as for ${speaker}`} value={detail.speaker_links[speaker] ?? ''} disabled={!!busy}
                  onChange={event => { stopClip(); void update(api.linkSpeaker(summary.id, speaker, event.target.value || null)); }}>
                  <option value="">Independent speaker</option>
                  {speakers.filter(name => name !== speaker && !detail.speaker_links[name]).map(name => <option key={name}>{name}</option>)}
                </select></label>}
              <select aria-label={`Voice for ${speaker}`} disabled={!!busy || !!detail.speaker_links[speaker]} value={match?.source === 'manual' ? selected : ''} onChange={event => { stopClip(); void update(api.voice(summary.id, speaker, event.target.value || null)); }}>
                <option value="">{match?.source === 'manual' ? 'Use automatic match' : `Auto · ${selected}`}</option>
                {Array.from(new Set([...voices, selected])).map(voice => <option key={voice} value={voice}>{voice}</option>)}
              </select></div>
            </div>;
          })}
        </> : <p className="empty-panel">Transcribe the video to match voices to its speakers.</p>}</div> :
          <div className="dialogue-body" ref={list}>
            {!transcript?.length && <p className="empty-panel">{transcript ? 'No dialogue was found in this video.' : 'Transcribe the video to review timed dialogue here.'}</p>}
            {transcript?.map(line => {
              const translated = tab === 'Translation';
              const value = translated ? translations[line.id] : line.text;
              const take = translated ? detail.clips[line.id] : undefined;
              const canGenerate = translated && currentTranslations.has(line.id);
              return <div className={`line-row ${currentLine === line.id ? 'is-current' : ''}`} key={line.id} data-line={line.id}>
                <button className="time-button" title="Play from this line" onClick={() => { stopClip(); command({ ms: line.start_ms, play: true }); }}>{duration(line.start_ms)}</button>
                <div><small>{line.speaker}</small>
                {editing === line.id ? <LineEditor line={line} value={value} length={summary.duration_ms}
                  cancel={() => setEditing(undefined)} save={async (newText, start, end) => {
                    const saved = await api.line(summary.id, line.id, translated, newText, start, end);
                    await update(Promise.resolve(saved)); setEditing(undefined);
                  }}/> : <div><p>{value || 'Translation pending'}</p>
                  {take && <small>{take.speed === null ? 'Voice outdated' : `Export speed · ${take.speed.toFixed(2)}×`}</small>}
                  {canGenerate && <button className="text-button retake" disabled={!!busy}
                    onClick={() => { stopClip(); regenerate(line.id); }}>{take ? 'Regenerate this line' : 'Generate this line'}</button>}
                </div>}</div>
                <div className="line-actions">
                  {take?.speed != null && editing !== line.id && <button disabled={!!busy} className="icon-button" aria-label={playingClip === line.id ? `Stop dubbed line ${line.id}` : `Play dubbed line ${line.id}`}
                    title={playingClip === line.id ? 'Stop' : 'Preview at export timing'} onClick={() => playClip(line.id)}>
                    {playingClip === line.id ? <Pause size={16}/> : <Volume2 size={16}/>}
                  </button>}
                  {value && editing !== line.id && <button className="text-button" disabled={!!busy} onClick={() => { stopClip(); setEditing(line.id); }}>Edit</button>}
                </div>
              </div>;
            })}
          </div>}
      </section>
      <div className="panel-monitor">
        {clipError && <p className="error" role="alert">{clipError}</p>}
        <Monitor detail={detail} source={source} setSource={value => { stopClip(); setSource(value); }} request={request} controller={controller}
          onTime={onTime} onPlay={stopClip} onPlayingChange={setMonitorPlaying}/>
      </div>
      <aside className="panel inspector" aria-label="Dubbing workflow">
        <div className="panel-title"><h2>Dubbing</h2><button className="text-button model-link" disabled={workflowLocked} onClick={() => setModels(true)}><Settings2 size={15}/> Models</button></div>
        <div className="inspector-body">
          <ModeSwitch mode={summary.workflow} change={setMode} disabled={workflowLocked}/>
          <div className="soundtrack-summary">
            <Layers size={17} aria-hidden="true"/>
            <div>
              <SoundtrackPicker value={detail.soundtrack_mode} change={mode => void changeSoundtrack(mode)} disabled={workflowLocked}/>
              {!dubOnly && <SeparatorPicker value={detail.models.separation_model} change={model => void chooseSeparator(model)} disabled={workflowLocked}/>}
              <p>{usesSeedAudio && detail.soundtrack === 'automatic' ? 'Sends the source audio to BytePlus for paid separation.'
                : detail.soundtrack === 'separated' && detail.layers?.dialogue_only ? 'Only speech in dialogue lines is replaced. Music, effects, laughter and songs between lines stay.'
                : soundtrackCopy[detail.soundtrack]}</p>
              {dubOnly && <div className="background-music">
                {detail.has_background_music && <p>Custom music added. Short tracks loop to fill the video.</p>}
                <button className="text-button" disabled={workflowLocked} onClick={() => void changeMusic()}>
                  {savingSoundtrack ? 'Working…' : detail.has_background_music ? 'Replace music' : 'Add background music'}
                </button>
                {detail.has_background_music && <button className="text-button" disabled={workflowLocked} onClick={() => void changeMusic(true)}>Remove music</button>}
              </div>}
              {soundtrackFailure && <p className="error" role="alert">{soundtrackFailure}</p>}
              {detail.soundtrack === 'automatic' && <button className="text-button" onClick={usesSeedAudio ? openKeys : openSoundtrackSettings}>
                {usesSeedAudio ? 'Manage BytePlus key' : usesBandit ? 'BandIt setup' : 'MDX-Net setup'} <ArrowRight size={13}/>
              </button>}
            </div>
          </div>
          {!manual && <button className="button primary run-button" disabled={workflowLocked} onClick={() => run('automatic', refresh)}>
            {busy ? <LoaderCircle className="spin" size={17}/> : <Play size={17} fill="currentColor"/>}
            {busy ? 'Dubbing in progress…' : progress.stage === 'complete' ? 'Run again' : progress.last_error ? 'Resume automatic dubbing' : 'Start automatic dubbing'}
          </button>}
          <PipelineSteps detail={detail} busy={!!busy} locked={workflowLocked} manual={manual} retry={retry}
            run={action => run(action, refreshable(action) ? refresh : false)}/>
          {!dubOnly && seedCopyrightFlag && <div className="soundtrack-error">
            <p role="alert">BytePlus flagged the separated audio for a possible copyright restriction. {detail.can_render_saved ? 'Your dubbed voices are saved.' : ''}</p>
            <button className="button secondary" disabled={workflowLocked} onClick={() => void chooseSeparator('bandit')}>Switch to BandIt</button>
          </div>}
          {transcript !== null && <label className="refresh-control"><input type="checkbox" disabled={!!busy} checked={refresh} onChange={event => setRefresh(event.target.checked)}/> Refresh saved dialogue with selected models</label>}
          {!manual && detail.can_render_saved && detail.soundtrack !== 'automatic' && !soundtrackError &&
            <button className="text-button offline-action" disabled={workflowLocked} onClick={() => run('render', false)}>Re-render saved audio</button>}
          <DriveSpace space={detail.space} includeSeparation={!dubOnly}/>
          <CostPanel item={summary}/>
        </div>
      </aside>
    </div>
    <Timeline detail={detail} clock={clock} source={source} playing={monitorPlaying} separating={!!busy && soundtrackStage} separator={separator}
      solo={listen} seek={seekTo} currentLine={currentLine} playingClip={playingClip} playClip={playClip}/>
    {models && <ProjectModels detail={detail} close={() => setModels(false)} saveModels={async value => {
      const saved = await api.models(summary.id, value);
      update(Promise.resolve(saved));
      return saved;
    }}/>}
  </main>;
}

type AppUpdateControl = {
  result?: UpdateStatus; checking: boolean; installing: boolean; processing: boolean; error: string;
  check: () => void; install: () => void;
};

function ConfigPage({ page, preferences, onSave, openKeys, notify, appUpdate, bandit, mdxModel, mdxBusy, setMdxInstalling, backToProject, appearance, savingAppearance, changeAppearance }: {
  page: 'Voices' | 'Presets' | 'Settings'; preferences: Preferences;
  onSave: (value: Preferences) => Promise<void>; openKeys: () => void; notify: (message: string) => void;
  appUpdate: AppUpdateControl;
  bandit: ReturnType<typeof useBanditSetup>;
  mdxModel: MdxModel;
  mdxBusy: boolean;
  setMdxInstalling: (installing: boolean) => void;
  backToProject?: () => void;
  appearance: Appearance;
  savingAppearance: boolean;
  changeAppearance: (value: Appearance) => void;
}) {
  const [draft, setDraft] = useState(preferences);
  const [busy, setBusy] = useState(false);
  const [systemTask, setTask] = useState('');
  useEffect(() => { setDraft(preferences); }, [preferences]);
  async function store(event: FormEvent) {
    event.preventDefault(); setBusy(true);
    try { await onSave(draft); notify('Preferences saved.'); } catch (error) { notify(String(error)); } finally { setBusy(false); }
  }
  async function system(label: string, action: () => Promise<string>, message: (result: string) => string) {
    setTask(label);
    try { notify(message(await action())); } catch (error) { notify(String(error)); } finally { setTask(''); }
  }
  const defaults = [['English → Swahili', 'English', 'Swahili'], ['Auto-detect → Swahili', 'auto', 'Swahili'], ['Swahili → English', 'Swahili', 'English']];
  return <main className="inner-page">
    <div className="page-heading"><h1>{page}</h1>{backToProject && <button className="text-button" onClick={backToProject}><ArrowLeft size={16}/> Back to project</button>}</div>
    {page === 'Settings' && <>
      <section className="workspace-card preferences settings-card appearance-settings" aria-labelledby="appearance-heading">
        <div className="card-title"><h2 id="appearance-heading">Appearance</h2></div>
        <div className="mode-switch" role="group" aria-labelledby="appearance-heading">
          <button aria-pressed={appearance === 'light'} disabled={savingAppearance} onClick={() => changeAppearance('light')}><Sun size={16} aria-hidden="true"/> Light</button>
          <button aria-pressed={appearance === 'dark'} disabled={savingAppearance} onClick={() => changeAppearance('dark')}><Moon size={16} aria-hidden="true"/> Dark</button>
        </div>
      </section>
      <BanditSettings setup={bandit}/>
      <MdxSettings initialModel={mdxModel} busy={mdxBusy} installState={setMdxInstalling} notify={notify}/>
    </>}
    <form className={`workspace-card preferences form ${page === "Settings" ? "settings-card" : ""}`} onSubmit={store}>
      {page === 'Voices' ? <>
        <div className="card-title"><h2>Fallback Gemini voice</h2></div>
        <p>Used when transcription cannot match a speaker’s voice confidently. Review automatic matches and overrides in each project.</p>
        <div className="voice-catalog">{Array.from(new Set([...voices, draft.default_voice])).map(voice =>
          <button type="button" key={voice} aria-pressed={draft.default_voice === voice} onClick={() => setDraft({ ...draft, default_voice: voice })}><Mic size={19}/> {voice}{draft.default_voice === voice && <Check size={17}/>}</button>
        )}</div>
      </> : page === 'Presets' ? <>
        <div className="card-title"><h2>Import defaults</h2></div>
        <div className="preset-buttons">{defaults.map(([name, source, target]) => <button key={name} type="button" className="button secondary" onClick={() => setDraft({ ...draft, source, target })}><Languages size={17}/> {name}</button>)}</div>
        <div className="form-grid"><label>Source language<input required value={draft.source} onChange={e => setDraft({ ...draft, source: e.target.value })}/></label>
        <label>Target language<input required value={draft.target} onChange={e => setDraft({ ...draft, target: e.target.value })}/></label></div>
      </> : <>
        <div className="settings-workflow">
          <div><h2>Default workflow</h2><p>Applied to newly imported videos.</p></div>
          <ModeSwitch mode={draft.workflow} change={workflow => setDraft({ ...draft, workflow })}/>
        </div>
        <ModelFields value={draft.models} change={models => setDraft({ ...draft, models })}/>
        <p className="model-note">Open a project’s Models panel to choose different models for that video.</p>
      </>}
      <div className="form-actions"><button className="button primary" disabled={busy}><Check size={17}/> Save preferences</button></div>
    </form>
    {page === 'Settings' && <section className="workspace-card preferences settings-card system-controls">
      <div className="card-title"><h2>Application</h2></div>
      <button className="button secondary" onClick={openKeys}><Crown size={18}/> Manage API keys</button>
      <button className="button secondary" onClick={() => void api.reveal().catch(error => notify(String(error)))}><FolderOpen size={18}/> Show project library</button>
      <button className="button secondary" disabled={!!systemTask} onClick={() => void system('tools', api.tools, () => 'FFmpeg and FFprobe are ready.')}><ArrowDownToLine size={18}/> {systemTask === 'tools' ? 'Checking media tools…' : 'Update FFmpeg and FFprobe'}</button>
    </section>}
    {page === 'Settings' && <section className="workspace-card preferences settings-card system-controls">
      <div className="card-title"><h2>App updates</h2></div>
      <p role="status">{appUpdate.result?.status === 'ready'
        ? `Version ${appUpdate.result.version} is ready to install.${appUpdate.processing ? ' Wait for processing to finish before restarting.' : ''}`
        : appUpdate.result?.status === 'current' ? 'Dubbing Machine is up to date.'
        : 'Updates download automatically. Install when you’re ready to restart.'}</p>
      {appUpdate.error && <div className="error" role="alert">{appUpdate.error}</div>}
      {appUpdate.result?.status === 'ready' ? <button className="button primary" disabled={appUpdate.processing || appUpdate.installing} onClick={appUpdate.install}>
        <Zap size={17}/> {appUpdate.installing ? 'Installing update…' : 'Install and restart'}
      </button> : <button className="button secondary" disabled={appUpdate.checking || appUpdate.installing} onClick={appUpdate.check}>
        {appUpdate.checking ? <LoaderCircle className="spin" size={17}/> : <ArrowDownToLine size={17}/>} {appUpdate.checking ? 'Checking and downloading…' : 'Check for updates'}
      </button>}
    </section>}
  </main>;
}

const initialPreferences: Preferences = { source: 'auto', target: 'Swahili', workflow: 'automatic', default_voice: 'Kore', models: recommendedModels };

export function App({ initialAppearance }: { initialAppearance: Appearance }) {
  const [appearance, setAppearance] = useState(initialAppearance);
  const [savingAppearance, setSavingAppearance] = useState(false);
  const [page, setPage] = useState<Page>('Home');
  const [projects, setProjects] = useState<Summary[]>([]);
  const [folders, setFolders] = useState<string[]>([]);
  const [folder, setFolder] = useState<string | null>(null);
  const [showBatch, setShowBatch] = useState(false);
  const [creatingFolder, setCreatingFolder] = useState(false);
  const [projectActions, setProjectActions] = useState<Summary>();
  const [showDeleted, setShowDeleted] = useState(false);
  const [deleted, setDeleted] = useState<DeletedProject[]>();
  const [restoring, setRestoring] = useState<string>();
  const [active, setActive] = useState<string>();
  const [returnProject, setReturnProject] = useState<string>();
  const [detail, setDetail] = useState<Detail>();
  const [preferences, setPreferences] = useState(initialPreferences);
  const [jobs, setJobs] = useState<Record<string, Action>>({});
  const [importing, setImporting] = useState<ImportRequest>();
  const [keys, setKeys] = useState(false);
  const [dragging, setDragging] = useState(false);
  const [query, setQuery] = useState('');
  const [message, setMessage] = useState('');
  const [updateResult, setUpdateResult] = useState<UpdateStatus>();
  const [checkingUpdate, setCheckingUpdate] = useState(false);
  const [installingUpdate, setInstallingUpdate] = useState(false);
  const [mdxInstalling, setMdxInstalling] = useState(false);
  const [updateError, setUpdateError] = useState('');
  const checkingRef = useRef(false);
  const announcedVersion = useRef<string | undefined>(undefined);
  const activeRef = useRef<string | undefined>(undefined);
  const appContent = useRef<HTMLDivElement>(null);
  const batch = useBatchDubbing();
  const batchProject = batch.running
    ? batch.snapshot?.queue?.items.find(item => item.status === 'processing')?.project_id
    : null;
  const projectJobs: Record<string, Action> = batchProject ? { ...jobs, [batchProject]: 'automatic' } : jobs;
  const pollBusy = Object.keys(jobs).length > 0 || batch.running;

  const notify = useCallback((value: string) => setMessage(value), []);
  async function changeAppearance(value: Appearance) {
    if (value === appearance || savingAppearance) return;
    setSavingAppearance(true);
    try {
      if (isTauri()) await api.setAppearance(value);
      document.documentElement.dataset.appearance = value;
      setAppearance(value);
    } catch (error) { notify(String(error)); } finally { setSavingAppearance(false); }
  }
  const bandit = useBanditSetup(page === 'Settings', pollBusy, notify);
  const setupModel = (returnProject && detail ? detail.models : preferences.models).separation_model;
  const mdxModel = setupModel === 'bandit' || setupModel === 'seed_audio' ? 'kim_vocal2' : setupModel;
  const checkAppUpdate = useCallback(async (manual = false) => {
    if (checkingRef.current) return;
    checkingRef.current = true;
    setCheckingUpdate(true);
    setUpdateError('');
    try {
      const result = await api.stageUpdate();
      setUpdateResult(result);
      if (result.status === 'ready' && announcedVersion.current !== result.version) {
        announcedVersion.current = result.version;
        notify(`Dubbing Machine ${result.version} is ready. Install it in Settings.`);
      }
    } catch (error) {
      if (manual) setUpdateError(String(error));
    } finally {
      checkingRef.current = false;
      setCheckingUpdate(false);
    }
  }, [notify]);

  async function installAppUpdate() {
    setInstallingUpdate(true);
    setUpdateError('');
    try {
      await api.installUpdate();
    } catch (error) {
      setUpdateError(String(error));
      setUpdateResult(undefined);
      setInstallingUpdate(false);
    }
  }
  const updateList = useCallback(async () => {
    setProjects(await api.list());
  }, []);
  const refresh = useCallback(async () => {
    const id = activeRef.current;
    await Promise.all([updateList(), id && api.project(id).then(value => {
      if (activeRef.current === id) setDetail(value);
    })]);
  }, [updateList]);

  useEffect(() => {
    if (!isTauri()) return;
    void updateList().catch(error => notify(String(error)));
    void api.folders().then(setFolders).catch(error => notify(String(error)));
    void api.preferences().then(setPreferences).catch(error => notify(String(error)));
  }, [notify, updateList]);

  useEffect(() => {
    if (!isTauri()) return;
    void checkAppUpdate();
    const timer = window.setInterval(() => void checkAppUpdate(), 4 * 60 * 60 * 1000);
    return () => window.clearInterval(timer);
  }, [checkAppUpdate]);

  useEffect(() => {
    if (!pollBusy) return;
    const timer = window.setInterval(() => void refresh().catch(() => {}), 1000);
    return () => window.clearInterval(timer);
  }, [pollBusy, refresh]);

  useEffect(() => {
    if (!isTauri() || batch.running) return;
    void refresh().catch(() => {});
  }, [batch.running, refresh]);

  useEffect(() => {
    if (!message) return;
    const timer = window.setTimeout(() => setMessage(''), 8000);
    return () => window.clearTimeout(timer);
  }, [message]);

  const prepare = useCallback((path: string) => {
    const file = path.split(/[/\\]/).pop() || 'Untitled video';
    const name = file.replace(/\.[^.]+$/, '').replace(/[<>:"/\\|?*]/g, ' ').trim().slice(0, 80);
    setImporting({ source: path, name: name || 'Untitled video', source_language: preferences.source, target_language: preferences.target,
      workflow: preferences.workflow, soundtrack_mode: 'dub_only', folder: page === 'Projects' && !showDeleted ? folder : null });
  }, [preferences, page, showDeleted, folder]);
  useEffect(() => {
    if (!isTauri()) return;
    let disposed = false;
    const unsubscribe = getCurrentWebview().onDragDropEvent(event => {
      if (disposed) return;
      const payload = event.payload;
      if (payload.type === 'enter' || payload.type === 'over') setDragging(true);
      if (payload.type === 'leave' || payload.type === 'drop') setDragging(false);
      if (payload.type === 'drop') {
        const path = payload.paths.find(value => /\.(mp4|mov|mkv|avi|webm|m4v)$/i.test(value));
        if (path) prepare(path);
        else notify('Choose an MP4, MOV, MKV, AVI, WebM, or M4V video.');
      }
    });
    void unsubscribe.catch(error => notify(String(error)));
    return () => { disposed = true; void unsubscribe.then(unlisten => unlisten()).catch(() => {}); };
  }, [notify, prepare]);

  async function choose() {
    try {
      const file = await open({ title: 'Choose a video', multiple: false, filters: [{ name: 'Video', extensions: ['mp4', 'mov', 'mkv', 'avi', 'webm', 'm4v'] }] });
      if (typeof file === 'string') prepare(file);
    } catch (error) { notify(String(error)); }
  }
  function navigate(destination: Page) {
    activeRef.current = undefined;
    setActive(undefined);
    setReturnProject(undefined);
    setPage(destination);
    appContent.current?.scrollTo({ top: 0 });
  }
  function openProject(id: string) {
    setPage('Projects');
    setActive(id);
    setReturnProject(undefined);
    activeRef.current = id;
    void api.project(id).then(value => { if (activeRef.current === id) setDetail(value); }).catch(error => notify(String(error)));
  }
  function openDeleted() {
    setShowDeleted(true);
    setDeleted(undefined);
    void api.deletedProjects().then(setDeleted).catch(error => { setDeleted([]); notify(String(error)); });
  }
  async function restore(id: string) {
    setRestoring(id);
    try {
      await api.restoreProject(id);
      setDeleted(items => items?.filter(item => item.id !== id));
      await updateList();
      notify('Project restored.');
    } catch (error) {
      notify(String(error));
    } finally {
      setRestoring(undefined);
    }
  }
  async function importProject(request: ImportRequest) {
    const value = await api.import(request);
    setImporting(undefined);
    setDetail(value);
    openProject(value.summary.id);
    await updateList();
  }
  function updateProject(action: Promise<Detail>) {
    return action.then(value => {
      if (activeRef.current === value.summary.id) setDetail(value);
      return updateList();
    }).catch(error => notify(String(error)));
  }
  function run(id: string, action: Action, refreshDialogue: boolean, segmentId?: number) {
    if (projectJobs[id]) return;
    setJobs(previous => ({ ...previous, [id]: action }));
    const request = segmentId === undefined ? api.run(id, action, refreshDialogue) : api.regenerateLine(id, segmentId);
    void request.then(value => {
      if (activeRef.current === id) setDetail(value);
      if (segmentId !== undefined) notify(`Voice for line ${segmentId} is ready to preview.`);
      else if (action === 'separate' && value.soundtrack_mode === 'preserve') notify('Vocals are separated. Listen to them in the monitor.');
      else if (value.summary.progress.stage === 'complete') notify('Dubbed video is ready.');
    }).catch(error => notify(String(error))).finally(() => {
      setJobs(previous => Object.fromEntries(Object.entries(previous).filter(([project]) => project !== id)));
      void refresh().catch(() => {});
    });
  }
  async function saveExport(item: Summary) {
    try {
      const path = await save({ title: 'Save dubbed video', defaultPath: `${item.name}-dubbed.mp4`, filters: [{ name: 'MP4 video', extensions: ['mp4'] }] });
      if (path) { await api.export(item.id, path); notify('Dubbed video saved.'); }
    } catch (error) { notify(String(error)); }
  }
  const reveal = (id: string) => void api.reveal(id).catch(error => notify(String(error)));
  const filtered = projects.filter(item => (!folder || item.folder === folder) && item.name.toLowerCase().includes(query.trim().toLowerCase()));

  return <div className="app-frame">
    <WindowBar appearance={appearance} savingAppearance={savingAppearance} changeAppearance={value => void changeAppearance(value)}/>
    <div className="app-body">
      <aside className={`sidebar ${active ? 'is-compact' : ''}`}>
        <nav aria-label="Main navigation">{nav.map(({ name, icon: Icon }) =>
          <button key={name} className={page === name ? 'selected' : ''} aria-current={page === name ? 'page' : undefined} title={name} onClick={() => navigate(name)}><Icon size={25}/> {name}</button>
        )}</nav>
        <div className="sidebar-footer">
          <SystemUsage/>
          <button className="api-keys" title="API Keys" onClick={() => setKeys(true)}><Crown size={27} fill="currentColor"/> API Keys</button>
        </div>
      </aside>
      <div className="app-content" ref={appContent}>
        {active ? detail?.summary.id === active ?
          <Workspace key={active} detail={detail} busy={projectJobs[active]} back={() => navigate('Projects')} run={(action, refresh) => run(active, action, refresh)}
            regenerate={segmentId => run(active, 'dub', false, segmentId)} setMode={mode => updateProject(api.workflow(active, mode))} update={updateProject} reveal={() => reveal(active)} exportVideo={() => void saveExport(detail.summary)}
            openKeys={() => setKeys(true)} openSoundtrackSettings={() => { navigate('Settings'); setReturnProject(active); }}/> :
            <main className="inner-page"><button className="text-button" onClick={() => navigate('Projects')}><ArrowLeft size={17}/> Projects</button><div className="empty-panel"><LoaderCircle className="spin"/> Loading project…</div></main>
          : page === 'Home' ? <Home choose={() => void choose()} projects={projects} go={openProject}
            all={() => { setShowDeleted(false); setFolder(null); navigate('Projects'); }} more={setProjectActions} dragging={dragging} jobs={projectJobs}/>
          : page === 'Projects' ? <main className="inner-page"><div className="page-heading"><h1>Projects</h1><div className="heading-actions">
            <button className="button secondary" onClick={() => setCreatingFolder(true)}><FolderPlus size={18}/> New folder</button>
            <button className="button secondary" onClick={() => setShowBatch(true)}>
              {batch.running ? <LoaderCircle className="spin" size={18}/> : <ListOrdered size={18}/>} Batch dubbing
            </button>
            <button className="button primary" onClick={() => void choose()}><Plus size={18}/> Import video</button>
          </div></div>
            <nav className="project-filters" aria-label="Project folders">
              <button aria-pressed={!showDeleted && folder === null} onClick={() => { setShowDeleted(false); setFolder(null); }}>All projects</button>
              {folders.map(value => <button key={value} aria-pressed={!showDeleted && folder === value} onClick={() => { setShowDeleted(false); setFolder(value); }}><Folder size={16}/> {value}</button>)}
              <button aria-pressed={showDeleted} onClick={openDeleted}><Trash2 size={16}/> Recently deleted</button>
            </nav>
            {showDeleted ? deleted?.length ? <div className="project-rows">
              {deleted.map(item => <div className="deleted-project" key={item.id}>
                <span>{item.name}</span><button className="button secondary" disabled={!!restoring} onClick={() => void restore(item.id)}>{restoring === item.id ? 'Restoring…' : 'Restore'}</button>
              </div>)}
            </div> : <div className="empty-row"><Trash2 size={24}/> {deleted ? 'No recently deleted projects.' : 'Loading recently deleted projects…'}</div> : <>
              <label className="search"><Search size={18}/><input placeholder="Search projects" aria-label="Search projects" value={query} onChange={e => setQuery(e.target.value)}/></label>
              {filtered.length ? <ProjectRows projects={filtered} go={openProject} more={setProjectActions} jobs={projectJobs}/> : <div className="empty-row"><FolderOpen size={24}/> {query.trim() ? 'No matching projects.' : folder ? 'Import a video or move a project into this folder.' : 'Import a video to create a project.'}</div>}
            </>}
          </main>
          : <ConfigPage key={page} page={page} preferences={preferences} onSave={async value => { await api.savePreferences(value); setPreferences(value); }} openKeys={() => setKeys(true)} notify={notify} bandit={bandit}
              mdxModel={mdxModel} mdxBusy={pollBusy || mdxInstalling || installingUpdate} setMdxInstalling={setMdxInstalling}
              appearance={appearance} savingAppearance={savingAppearance} changeAppearance={value => void changeAppearance(value)}
              backToProject={returnProject ? () => openProject(returnProject) : undefined}
              appUpdate={{ result: updateResult, checking: checkingUpdate, installing: installingUpdate, processing: pollBusy || !!importing || bandit.pending === 'install' || mdxInstalling, error: updateError, check: () => void checkAppUpdate(true), install: () => void installAppUpdate() }}/>}
      </div>
    </div>
    {importing && <ImportDialog key={importing.source} request={importing} folders={folders} close={() => setImporting(undefined)} submit={importProject}/>}
    {creatingFolder && <FolderDialog close={() => setCreatingFolder(false)} create={async name => {
      setFolders(await api.createFolder(name));
      setShowDeleted(false);
      setFolder(name);
      setQuery('');
      setCreatingFolder(false);
    }}/>}
    {showBatch && <Modal title="Batch dubbing" close={() => setShowBatch(false)}>
      <BatchDubbing batch={batch} folder={showDeleted ? null : folder} projects={projects}
        openProject={id => { setShowBatch(false); openProject(id); }}
        onPrepared={() => void api.folders().then(setFolders).catch(error => notify(String(error)))}/>
    </Modal>}
    {projectActions && <ProjectActions key={projectActions.id} project={projectActions} folders={folders} running={!!projectJobs[projectActions.id]}
      close={() => setProjectActions(undefined)} onChanged={() => void updateList().catch(error => notify(String(error)))} openCopy={openProject}/>}
    {keys && <KeysDialog close={() => setKeys(false)}/>}
    {message && <div className="toast" role="status"><span>{message}</span><button className="icon-button" aria-label="Dismiss notification" onClick={() => setMessage('')}><X size={17}/></button></div>}
  </div>;
}
