import { useState, type FormEvent } from 'react';
import type { Detail, Segment } from './api';

export function LineEditor({ line, value, length, cancel, save }: {
  line: Segment; value: string; length: number; cancel: () => void;
  save: (text: string, start: number, end: number) => Promise<void>;
}) {
  const [text, setText] = useState(value);
  const [start, setStart] = useState(String(line.start_ms / 1000));
  const [end, setEnd] = useState(String(line.end_ms / 1000));
  const [error, setError] = useState('');
  const [saving, setSaving] = useState(false);
  async function submit(event: FormEvent) {
    event.preventDefault();
    const from = Math.round(Number(start) * 1000);
    const to = Math.round(Number(end) * 1000);
    if (from >= to) { setError('Start must be earlier than end.'); return; }
    setSaving(true); setError('');
    try { await save(text, from, to); }
    catch (reason) { setError(String(reason)); setSaving(false); }
  }
  return <form className="line-edit" onSubmit={submit}>
    <textarea aria-label="Dialogue text" value={text} onChange={e => setText(e.target.value)} autoFocus required/>
    <div className="line-times">{([['Start', start, setStart], ['End', end, setEnd]] as const).map(([label, current, change]) =>
      <label key={label}>{label} (s)<input type="number" min="0" max={length / 1000} step="0.001" required value={current}
        onChange={event => change(event.target.value)}/></label>)}</div>
    {error && <p className="error" role="alert">{error}</p>}
    <button className="button primary" disabled={saving || !text.trim()}>Save</button>
    <button type="button" className="button secondary" disabled={saving} onClick={cancel}>Cancel</button>
  </form>;
}

const size = (bytes: number) => bytes < 1_000_000_000 ? `${Math.ceil(bytes / 1_000_000)} MB` : `${(bytes / 1_000_000_000).toFixed(1)} GB`;

export function DriveSpace({ space, includeSeparation }: { space: Detail['space']; includeSeparation: boolean }) {
  const free = space.available_bytes;
  return <div className="drive-space">
    <strong>Project drive</strong>
    <span>{free === null ? 'Free space unavailable' : `${size(free)} free`}</span>
    <small>Estimated additional space · {includeSeparation && <>separation {size(space.separation_bytes)} · </>}through export {size(space.render_bytes)}</small>
    {free !== null && free < space.render_bytes && <p className="error">Free about {size(space.render_bytes - free)} more for export.</p>}
  </div>;
}
