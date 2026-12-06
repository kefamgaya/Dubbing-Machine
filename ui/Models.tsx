import { useId } from 'react';
import { AudioLines, Languages, Mic, RotateCcw } from 'lucide-react';
import type { ModelConfig, Provider } from './api';

export const recommendedModels: ModelConfig = {
  transcription_provider: 'gemini',
  gemini_transcription_model: 'gemini-3.8-flash',
  openrouter_transcription_model: 'google/gemini-3.8-flash',
  translation_model: 'google/gemini-4-neon',
  speech_model: 'gemini-3.8-flash-tts',
};

type ModelKey = Exclude<keyof ModelConfig, 'transcription_provider'>;
type Choice = [id: string, label: string];
const options: Record<ModelKey, Choice[]> = {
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
  speech_model: [
    ['gemini-3.8-flash-tts', 'Gemini 3.8 Flash TTS'],
    ['gemini-3.8-flash-lite-tts', 'Gemini 3.8 Flash-Lite TTS'],
  ],
};

function Picker({ model, value, change }: { model: ModelKey; value: string; change: (value: string) => void }) {
  const field = useId();
  const choices = options[model];
  const matched = choices.some(([id]) => id === value);
  const editing = !matched;
  return <div className="model-picker">
    <label htmlFor={field}>Model</label>
    <select id={field} value={editing ? 'custom' : value} onChange={e => {
      const selected = e.target.value;
      change(selected === 'custom' ? '' : selected);
    }}>
      {choices.map(([id, label], index) => <option key={id} value={id}>{label}{index === 0 ? ' · Recommended' : ''}</option>)}
      <option value="custom">Custom model ID…</option>
    </select>
    {editing && <label className="custom-model">Custom model ID
      <input required maxLength={140} autoComplete="off" spellCheck={false} value={value} onChange={e => change(e.target.value)}/>
    </label>}
  </div>;
}

export function ModelFields({ value, change }: { value: ModelConfig; change: (models: ModelConfig) => void }) {
  const field = value.transcription_provider === 'gemini' ? 'gemini_transcription_model' : 'openrouter_transcription_model';
  const reset = () => change({ ...recommendedModels });
  return <section className="model-fields" aria-label="AI models">
    <div className="card-title"><h2>AI models</h2><button type="button" className="text-button reset-models" onClick={reset}><RotateCcw size={14}/> Restore defaults</button></div>
    <div className="model-row">
      <span className="model-icon"><AudioLines size={20}/></span>
      <div className="model-copy"><h3>Transcription</h3><p>Timed dialogue and speaker labels.</p>
        <label>Provider<select value={value.transcription_provider} onChange={e => change({ ...value, transcription_provider: e.target.value as Provider })}><option value="gemini">Gemini</option><option value="open_router">OpenRouter</option></select></label>
      </div>
      <Picker key={field} model={field} value={value[field]} change={model => change({ ...value, [field]: model })}/>
    </div>
    <div className="model-row">
      <span className="model-icon"><Languages size={20}/></span>
      <div className="model-copy"><h3>Translation</h3><p>Natural dialogue through OpenRouter.</p></div>
      <Picker model="translation_model" value={value.translation_model} change={translation_model => change({ ...value, translation_model })}/>
    </div>
    <div className="model-row">
      <span className="model-icon"><Mic size={20}/></span>
      <div className="model-copy"><h3>Voice generation</h3><p>Spoken dialogue through Gemini.</p></div>
      <Picker model="speech_model" value={value.speech_model} change={speech_model => change({ ...value, speech_model })}/>
    </div>
  </section>;
}
