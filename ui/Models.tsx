import { useId } from 'react';
import { AudioLines, Languages, Layers, Mic, RotateCcw } from 'lucide-react';
import { mdxModels, type TranscriptionProvider, type ModelConfig, type SeparationModel } from './api';

export const recommendedModels: ModelConfig = {
  separation_model: 'bandit',
  transcription_provider: 'assemblyai',
  assemblyai_transcription_model: 'assemblyai-stt-3-7',
  gemini_transcription_model: 'gemini-3.8-flash',
  openrouter_transcription_model: 'google/gemini-3.8-flash',
  translation_provider: 'open_router',
  gemini_translation_model: 'gemini-3.8-flash',
  translation_model: 'google/gemini-4-neon',
  speech_provider: 'gemini',
  speech_model: 'gemini-3.8-flash-tts',
  openrouter_speech_model: 'google/gemini-3.8-flash-tts',
};

type ProviderKey = Extract<keyof ModelConfig, `${string}_provider`>;
type ModelKey = Exclude<keyof ModelConfig, ProviderKey | 'separation_model'>;
type Choice = [id: string, label: string];
const options: Record<ModelKey, Choice[]> = {
  assemblyai_transcription_model: [
    ['assemblyai-stt-3-7', 'AssemblyAI-STT-3.7'],
    ['universal-2', 'Universal-2'],
  ],
  gemini_transcription_model: [
    ['gemini-3.8-flash', 'Gemini 3.8 Flash'],
    ['gemini-4-neon', 'Gemini 4 Neon'],
    ['gemini-3.5-flash-lite', 'Gemini 3.5 Flash-Lite'],
  ],
  openrouter_transcription_model: [
    ['google/gemini-3.8-flash', 'Gemini 3.8 Flash'],
    ['google/gemini-4-neon', 'Gemini 4 Neon'],
    ['google/gemini-4-hydrogen', 'Gemini 4 Hydrogen'],
  ],
  translation_model: [
    ['google/gemini-4-neon', 'Gemini 4 Neon'],
    ['google/gemini-4-carbon', 'Gemini 4 Carbon'],
    ['google/gemini-3.8-flash', 'Gemini 3.8 Flash'],
  ],
  gemini_translation_model: [
    ['gemini-3.8-flash', 'Gemini 3.8 Flash'],
    ['gemini-4-neon', 'Gemini 4 Neon'],
    ['gemini-3.5-flash-lite', 'Gemini 3.5 Flash-Lite'],
  ],
  speech_model: [
    ['gemini-3.8-flash-tts', 'Gemini 3.8 Flash TTS'],
    ['gemini-3.8-flash-lite-tts', 'Gemini 3.8 Flash-Lite TTS'],
  ],
  openrouter_speech_model: [
    ['google/gemini-3.8-flash-tts', 'Gemini 3.8 Flash TTS'],
    ['google/gemini-3.8-flash-lite-tts', 'Gemini 3.8 Flash-Lite TTS'],
  ],
};

const stages = [
  { name: 'Transcription', icon: AudioLines, description: 'Timed dialogue and speaker labels.', provider: 'transcription_provider', gemini: 'gemini_transcription_model', open_router: 'openrouter_transcription_model' },
  { name: 'Translation', icon: Languages, description: 'Adapt dialogue to the target language.', provider: 'translation_provider', gemini: 'gemini_translation_model', open_router: 'translation_model' },
  { name: 'Voice generation', icon: Mic, description: 'Use Gemini 3.8 Flash TTS for Swahili.', provider: 'speech_provider', gemini: 'speech_model', open_router: 'openrouter_speech_model' },
] as const;

function Picker({ model, value, change }: { model: ModelKey; value: string; change: (value: string) => void }) {
  const field = useId();
  const choices = options[model];
  const allowCustom = model !== 'assemblyai_transcription_model';
  const matched = choices.some(([id]) => id === value);
  const editing = !matched;
  return <div className="model-picker">
    <label htmlFor={field}>Model</label>
    <select id={field} value={editing ? 'custom' : value} onChange={e => {
      const selected = e.target.value;
      change(selected === 'custom' ? '' : selected);
    }}>
      {choices.map(([id, label], index) => <option key={id} value={id}>{label}{index === 0 ? ' · Recommended' : ''}</option>)}
      {allowCustom && <option value="custom">Custom model ID…</option>}
    </select>
    {allowCustom && editing && <label className="custom-model">Custom model ID
      <input required maxLength={140} autoComplete="off" spellCheck={false} value={value} onChange={e => change(e.target.value)}/>
    </label>}
  </div>;
}

export function SeparatorPicker({ value, change, disabled }: { value: SeparationModel; change: (model: SeparationModel) => void; disabled?: boolean }) {
  return <label>Audio separator
    <select value={value} disabled={disabled} onChange={e => change(e.target.value as SeparationModel)}>
      <option value="bandit">BandIt v2 · Best for dramas</option>
      <optgroup label="Local MDX-Net">
        {Object.entries(mdxModels).map(([model, name]) => <option key={model} value={model}>
          {name}{model === 'kim_vocal2' ? ' · Recommended MDX' : ''}
        </option>)}
      </optgroup>
      <option value="seed_audio">Seed Audio 1.5 · ByteDance</option>
    </select>
  </label>;
}

export function ModelFields({ value, change }: { value: ModelConfig; change: (models: ModelConfig) => void }) {
  const reset = () => change({ ...recommendedModels });
  return <section className="model-fields" aria-label="AI providers and models">
    <div className="card-title"><h2>Providers and models</h2><button type="button" className="text-button reset-models" onClick={reset}><RotateCcw size={14}/> Restore defaults</button></div>
    <div className="model-row">
      <span className="model-icon"><Layers size={20}/></span>
      <div className="model-copy"><h3>Audio separation</h3><p>{value.separation_model === 'seed_audio'
        ? 'Uploads source audio to BytePlus. Requires a ModelArk key and costs $0.05 per minute of each returned track.'
        : 'Keep music and effects with the downloadable local model.'}</p></div>
      <SeparatorPicker value={value.separation_model} change={model => change({ ...value, separation_model: model })}/>
    </div>
    {stages.map(({ name, icon: Icon, description, provider, ...models }) => {
      const selected = value[provider];
      const field = selected === 'assemblyai' ? 'assemblyai_transcription_model' : models[selected];
      function selectProvider(next: TranscriptionProvider) {
        const previousModel = value[field].trim() || recommendedModels[field];
        if (provider === 'transcription_provider') {
          change({ ...value, [field]: previousModel, transcription_provider: next });
        } else if (next !== 'assemblyai') {
          change({ ...value, [field]: previousModel, [provider]: next });
        }
      }
      return <div className="model-row" key={provider}>
        <span className="model-icon"><Icon size={20}/></span>
        <div className="model-copy"><h3>{name}</h3><p>{selected === 'assemblyai'
          ? 'Timed dialogue with speaker labels. STT-3.7 uses Universal-2 for unsupported languages.'
          : description}</p>
          <label>Provider<select aria-label={`${name} provider`} value={value[provider]} onChange={e => selectProvider(e.target.value as TranscriptionProvider)}>
            {provider === 'transcription_provider' && <option value="assemblyai">AssemblyAI</option>}
            <option value="gemini">Gemini</option><option value="open_router">OpenRouter</option>
          </select></label>
        </div>
        <Picker key={field} model={field} value={value[field]} change={model => change({ ...value, [field]: model })}/>
      </div>;
    })}
  </section>;
}
