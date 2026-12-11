import { Channel, convertFileSrc, invoke } from '@tauri-apps/api/core';

export type Mode = 'automatic' | 'manual';
export type SoundtrackMode = 'dub_only' | 'preserve';
export type Appearance = 'light' | 'dark';
export type InferenceProvider = 'gemini' | 'open_router';
export type TranscriptionProvider = InferenceProvider | 'assemblyai';
export type Provider = TranscriptionProvider | 'byteplus';
export const providerName: Record<Provider, string> = { gemini: 'Gemini', open_router: 'OpenRouter', byteplus: 'BytePlus ModelArk', assemblyai: 'AssemblyAI' };
export type Action = 'automatic' | 'separate' | 'transcribe' | 'translate' | 'dub' | 'render';
export type Stage = 'imported' | 'preparing_soundtrack' | 'separating_soundtrack' | 'soundtrack_ready' | 'extracting' | 'transcribing' | 'transcript_ready' | 'translating' | 'translation_ready' | 'synthesizing' | 'preparing_separator' | 'separating_audio' | 'rendering' | 'complete';
export interface Progress {
  stage: Stage; completed: number; total: number; last_error: string | null;
  rate_limit: { provider: Provider; retry_at_ms: number; attempt: number; max_retries: number } | null;
  detail?: string | null;
}
export interface StageCost { requests: number; reported_usd: number; estimated_usd: number; unknown_requests: number }
export interface Cost {
  total_api_cost_usd: number | null; recorded_subtotal_usd: number; reported_usd: number;
  estimated_usd: number; unknown_requests: number; stages: Record<string, StageCost>;
}
export interface Summary {
  id: string; name: string; duration_ms: number; source_language: string; target_language: string;
  folder: string | null;
  progress: Progress; thumbnail: string | null; exported: boolean; updated_at: number; workflow: Mode; cost: Cost;
}
export interface DeletedProject { id: string; name: string }
export interface SystemUsage {
  cpu_percent: number | null; used_memory: number; total_memory: number;
  gpus: { name: string; percent: number }[];
}
export type BatchInput = { kind: 'files'; path: string } | { kind: 'projects'; folder: string };
export interface BatchItem {
  name: string; project_id: string | null; status: 'pending' | 'processing' | 'complete' | 'failed'; error: string | null;
}
export interface BatchSnapshot {
  running: boolean; pausing: boolean;
  queue: { id: string; label: string; folder: string; languages: [string, string] | null; items: BatchItem[] } | null;
}
export interface Segment { id: number; start_ms: number; end_ms: number; speaker: string; text: string }
export interface ModelConfig {
  separation_model: SeparationModel;
  transcription_provider: TranscriptionProvider;
  assemblyai_transcription_model: string;
  gemini_transcription_model: string;
  openrouter_transcription_model: string;
  translation_provider: InferenceProvider;
  gemini_translation_model: string;
  translation_model: string;
  speech_provider: InferenceProvider;
  speech_model: string;
  openrouter_speech_model: string;
}
export const mdxModels = {
  kim_vocal2: 'Kim Vocal 2',
  kim_vocal1: 'Kim Vocal 1',
  mdx_voc_ft: 'UVR-MDX-NET-Voc_FT',
  mdx_main: 'UVR-MDX-NET Main',
  mdx_net3: 'UVR-MDX-NET 3',
} as const;
export type MdxModel = keyof typeof mdxModels;
export type SeparationModel = 'bandit' | 'seed_audio' | MdxModel;
export const separatorName: Record<SeparationModel, string> = { bandit: 'BandIt v2', seed_audio: 'Seed Audio 1.5', ...mdxModels };
export interface VoiceMatch {
  voice: string;
  suggested_voice: string;
  profile: 'masculine' | 'feminine' | 'unclear';
  source: 'automatic' | 'default' | 'manual';
}
export interface Detail {
  /** Streaming URLs served by the app's loopback media server. */
  summary: Summary; original: string; export: string | null; transcript: Segment[] | null;
  /** With dialogue_only, vocals hold only the speech the dub replaces (at windows, in ms) and background keeps every other voice. */
  layers: { vocals: string | null; background: string | null; dialogue_only: boolean; windows: [number, number][] } | null;
  clips: Record<number, { speed: number | null }>;
  current_translations: number[];
  speaker_links: Record<string, string>;
  space: { available_bytes: number | null; separation_bytes: number; render_bytes: number };
  translations: Record<number, string>; translation_ready: boolean;
  soundtrack: 'automatic' | 'separated' | 'provided' | 'original' | 'dub_only'; can_render_saved: boolean;
  soundtrack_mode: SoundtrackMode; has_background_music: boolean;
  voices: Record<string, VoiceMatch>; default_voice: string; models: ModelConfig; model_override: boolean;
}
export interface Preferences {
  source: string; target: string; workflow: Mode; default_voice: string; models: ModelConfig;
}
export type BanditDevice = 'cpu' | 'cuda';
export interface BanditStatus {
  device: BanditDevice; cuda_supported: boolean; model_installed: boolean; runtime_installed: boolean;
}
export interface MdxStatus {
  device: BanditDevice; cuda_supported: boolean; runtime_installed: boolean;
  models: { model: MdxModel; bytes: number; installed: boolean }[];
}
export type SetupProgress = { stage: 'downloading_model'; downloaded: number; total: number } | { stage: 'installing_runtime' };
export type UpdateStatus = { status: 'current' } | { status: 'ready'; version: string };
export interface ImportRequest { source: string; name: string; source_language: string; target_language: string; workflow: Mode; soundtrack_mode: SoundtrackMode; folder: string | null }

export const api = {
  list: () => invoke<Summary[]>('list_projects'),
  folders: () => invoke<string[]>('list_folders'),
  createFolder: (name: string) => invoke<string[]>('create_folder', { name }),
  moveToFolder: (id: string, folder: string | null) => invoke<void>('move_to_folder', { id, folder }),
  duplicate: (id: string) => invoke<string>('duplicate_project', { id }),
  deleteProject: (id: string) => invoke<void>('delete_project', { id }),
  deletedProjects: () => invoke<DeletedProject[]>('list_deleted_projects'),
  restoreProject: (id: string) => invoke<string>('restore_project', { id }),
  systemUsage: () => invoke<SystemUsage>('system_usage'),
  batchStatus: () => invoke<BatchSnapshot>('batch_status'),
  prepareBatch: (input: BatchInput) => invoke<BatchSnapshot>('prepare_batch', { input }),
  runBatch: (retryFailed: boolean) => invoke<BatchSnapshot>('run_batch', { retryFailed }),
  pauseBatch: () => invoke<void>('pause_batch'),
  project: (id: string) => invoke<Detail>('get_project', { id }),
  import: (request: ImportRequest) => invoke<Detail>('import_video', { request }),
  run: (id: string, action: Action, refresh: boolean) => invoke<Detail>('process_project', { id, action, refresh }),
  workflow: (id: string, workflow: Mode) => invoke<Detail>('set_workflow', { id, workflow }),
  models: (id: string, models: ModelConfig | null) => invoke<Detail>('set_project_models', { id, models }),
  soundtrackMode: (id: string, mode: SoundtrackMode) => invoke<Detail>('set_soundtrack_mode', { id, mode }),
  backgroundMusic: (id: string, source: string | null) => invoke<Detail>('set_background_music', { id, source }),
  separator: (id: string, model: SeparationModel) => invoke<Detail>('set_project_separator', { id, model }),
  line: (id: string, segmentId: number, translated: boolean, text: string, startMs: number, endMs: number) => invoke<Detail>('save_line', { id, segmentId, translated, text, startMs, endMs }),
  regenerateLine: (id: string, segmentId: number) => invoke<Detail>('regenerate_line', { id, segmentId }),
  previewLine: (id: string, segmentId: number) => invoke<string>('preview_line', { id, segmentId }),
  linkSpeaker: (id: string, speaker: string, target: string | null) => invoke<Detail>('set_speaker', { id, speaker, link: true, target }),
  voice: (id: string, speaker: string, voice: string | null) => invoke<Detail>('set_speaker', { id, speaker, voice }),
  preferences: () => invoke<Preferences>('get_preferences'),
  appearance: () => invoke<Appearance>('get_appearance'),
  setAppearance: (appearance: Appearance) => invoke<void>('set_appearance', { appearance }),
  savePreferences: (preferences: Preferences) => invoke<void>('save_preferences', { preferences }),
  banditStatus: () => invoke<BanditStatus>('bandit_status'),
  banditDevice: (device: BanditDevice) => invoke<BanditStatus>('set_bandit_device', { device }),
  installBandit: (progress: (value: SetupProgress) => void) => {
    const onProgress = new Channel<SetupProgress>();
    onProgress.onmessage = progress;
    return invoke<BanditStatus>('install_bandit', { onProgress });
  },
  mdxStatus: () => invoke<MdxStatus>('mdx_status'),
  mdxDevice: (device: BanditDevice) => invoke<MdxStatus>('set_mdx_device', { device }),
  installMdx: (model: MdxModel, progress: (value: SetupProgress) => void) => {
    const onProgress = new Channel<SetupProgress>();
    onProgress.onmessage = progress;
    return invoke<MdxStatus>('install_mdx', { model, onProgress });
  },
  keys: () => invoke<[boolean, boolean, boolean, boolean]>('key_status'),
  key: (provider: Provider, key: string) => invoke<void>('save_key', { provider, key }),
  reveal: (id?: string) => invoke<void>('reveal_project', { id: id ?? null }),
  preparePreview: (id: string, dubbed: boolean) => invoke<string>('prepare_video_preview', { id, dubbed }),
  openVideo: (id: string, dubbed: boolean) => invoke<void>('open_project_video', { id, dubbed }),
  export: (id: string, destination: string) => invoke<void>('export_copy', { id, destination }),
  tools: () => invoke<string>('update_tools'),
  stageUpdate: () => invoke<UpdateStatus>('stage_app_update'),
  installUpdate: () => invoke<void>('install_app_update'),
};

export const title: Record<Stage, string> = {
  imported: 'Ready to dub', extracting: 'Preparing audio', transcribing: 'Transcribing',
  preparing_soundtrack: 'Preparing vocal separation', separating_soundtrack: 'Separating vocals', soundtrack_ready: 'Vocals separated',
  transcript_ready: 'Transcript ready', translating: 'Translating', translation_ready: 'Translation ready',
  synthesizing: 'Generating voices', preparing_separator: 'Preparing vocal separation', separating_audio: 'Separating vocals', rendering: 'Rendering final video', complete: 'Completed',
};

export const asset = (path: string) => convertFileSrc(path);
export function duration(ms: number) {
  const total = Math.floor(ms / 1000);
  const minutes = Math.floor(total / 60).toString().padStart(2, '0');
  return `${minutes}:${(total % 60).toString().padStart(2, '0')}`;
}

export const usd = new Intl.NumberFormat('en-US', {
  style: 'currency', currency: 'USD', minimumFractionDigits: 2, maximumFractionDigits: 6,
}).format;
