import { useEffect, useRef, type ComponentType, type CSSProperties, type PointerEvent, type ReactNode } from 'react';
import { AudioLines, Captions, Clapperboard, Headphones, Mic, Music, Pause } from 'lucide-react';
import { asset, type Detail } from './api';
import { clock as format, type Source } from './Monitor';

export interface Clock {
  get: () => number;
  set: (ms: number) => void;
  subscribe: (listener: (ms: number) => void) => () => void;
}

/** A tiny store for the playhead, so moving it does not re-render the editor. */
export function createClock(): Clock {
  let value = 0;
  const listeners = new Set<(ms: number) => void>();
  return {
    get: () => value,
    set(ms) {
      value = ms;
      listeners.forEach(listener => listener(ms));
    },
    subscribe(listener) {
      listeners.add(listener);
      return () => { listeners.delete(listener); };
    },
  };
}

const tickSteps = [1, 2, 5, 10, 15, 30, 60, 120, 300, 600, 900, 1800, 3600];
const speakerColors = ['#4f7fe0', '#d27a26', '#2f9a6c', '#a752cc', '#cf4a62', '#2496aa'];

interface Track {
  id: string;
  name: string;
  icon: ComponentType<{ size?: number }>;
  solo?: Source | null;
  soloLabel?: string;
  content: ReactNode;
}

export function Timeline({ detail, clock, source, playing, separating, separator, solo, seek, currentLine, playingClip, playClip }: {
  detail: Detail;
  clock: Clock;
  source: Source;
  playing: boolean;
  separating: boolean;
  separator: string;
  solo: (source: Source) => void;
  seek: (ms: number) => void;
  currentLine?: number;
  playingClip?: number;
  playClip: (id: number) => void;
}) {
  const { summary, transcript, translations, layers } = detail;
  const length = Math.max(1, summary.duration_ms);
  const lanes = useRef<HTMLDivElement>(null);
  const playhead = useRef<HTMLDivElement>(null);
  const readout = useRef<HTMLSpanElement>(null);
  const scrubbing = useRef(false);
  const at = (ms: number) => `${Math.min(100, Math.max(0, (ms / length) * 100))}%`;
  const span = (start: number, end: number) => `${Math.max(0.15, ((end - start) / length) * 100)}%`;

  useEffect(() => {
    const draw = (ms: number) => {
      if (playhead.current) playhead.current.style.left = at(ms);
      if (readout.current) readout.current.textContent = format(ms / 1000, true);
    };
    draw(clock.get());
    return clock.subscribe(draw);
  // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [clock, length]);

  function timeAt(event: PointerEvent<HTMLDivElement>) {
    const rect = lanes.current?.getBoundingClientRect();
    if (!rect || rect.width <= 0) return 0;
    return Math.min(length, Math.max(0, ((event.clientX - rect.left) / rect.width) * length));
  }
  function scrubStart(event: PointerEvent<HTMLDivElement>) {
    if (event.button !== 0 || (event.target as HTMLElement).closest('[data-block]')) return;
    scrubbing.current = true;
    event.currentTarget.setPointerCapture(event.pointerId);
    seek(timeAt(event));
  }
  function scrubMove(event: PointerEvent<HTMLDivElement>) {
    if (scrubbing.current) seek(timeAt(event));
  }
  function scrubEnd(event: PointerEvent<HTMLDivElement>) {
    scrubbing.current = false;
    if (event.currentTarget.hasPointerCapture(event.pointerId)) event.currentTarget.releasePointerCapture(event.pointerId);
  }

  const seconds = length / 1000;
  const step = tickSteps.find(value => seconds / value <= 9) ?? 3600;
  const ticks = Array.from({ length: Math.floor(seconds / step) + 1 }, (_, index) => index * step);
  const speakers = Array.from(new Set(transcript?.map(line => line.speaker)));
  const color = (speaker: string) => speakerColors[speakers.indexOf(speaker) % speakerColors.length];
  const clips = transcript?.filter(line => detail.clips[line.id]?.speed != null) ?? [];
  const speechOnly = !!layers?.dialogue_only;
  const dubOnly = detail.soundtrack_mode === 'dub_only';
  const layerEmpty = dubOnly ? 'Add background music in Dubbing'
    : detail.soundtrack === 'provided' ? 'Using your supplied music-and-effects track'
    : detail.soundtrack === 'original' ? 'No dialogue to separate'
    : separating ? `Separating with ${separator}…` : 'Run “Separate vocals” to create this layer';

  const tracks: Track[] = [
    {
      id: 'video', name: 'Video', icon: Clapperboard, solo: 'original', soloLabel: 'original audio',
      content: <div className="clip video-clip" style={{ left: 0, width: '100%', backgroundImage: summary.thumbnail ? `url("${asset(summary.thumbnail)}")` : undefined }}>
        <span>{summary.name}</span>
      </div>,
    },
    {
      id: 'dialogue', name: 'Dialogue', icon: Captions,
      content: transcript?.length ? transcript.map(line =>
        <button type="button" data-block key={line.id} className={`clip line-clip ${currentLine === line.id ? 'is-current' : ''}`}
          style={{ left: at(line.start_ms), width: span(line.start_ms, line.end_ms), '--speaker': color(line.speaker) } as CSSProperties}
          title={`${format(line.start_ms / 1000)} · ${line.speaker}: ${line.text}`} onClick={() => seek(line.start_ms)}>
          <span>{line.text}</span>
        </button>)
        : <span className="lane-empty">{transcript ? 'No dialogue found' : 'Transcribe to place the dialogue here'}</span>,
    },
    {
      id: 'dubbed', name: 'Dubbed', icon: Mic, solo: detail.export ? 'dubbed' : null, soloLabel: 'dubbed video',
      content: clips.length ? clips.map(line =>
        <button type="button" data-block key={line.id} className={`clip dub-clip ${playingClip === line.id ? 'is-playing' : ''}`}
          style={{ left: at(line.start_ms), width: span(line.start_ms, line.end_ms) }}
          title={`Preview at export timing: ${translations[line.id] ?? ''}`} onClick={() => playClip(line.id)}>
          {playingClip === line.id && <Pause size={11}/>}<span>{translations[line.id] ?? `Line ${line.id}`}</span>
        </button>)
        : <span className="lane-empty">Generate voices to place them here</span>,
    },
    {
      id: 'vocals', name: speechOnly ? 'Speech' : 'Vocals', icon: AudioLines, solo: layers?.vocals ? 'vocals' : null,
      soloLabel: speechOnly ? 'speech the dub replaces' : 'isolated vocals',
      content: !layers?.vocals ? <span className="lane-empty">{layerEmpty}</span>
        : !speechOnly ? <div className="clip layer-clip vocals" style={{ left: 0, width: '100%' }}><span>Vocals · {separator}</span></div>
        : layers.windows.length ? layers.windows.map(([start, end]) =>
          <div key={start} className="clip layer-clip vocals" style={{ left: at(start), width: span(start, end) }}
            title={`Replaced by the dub: ${format(start / 1000)}–${format(end / 1000)}`}><span>Speech</span></div>)
        : <span className="lane-empty">No speech to replace</span>,
    },
    {
      id: 'background', name: dubOnly ? 'Music' : 'Music & FX', icon: Music, solo: layers?.background ? 'background' : null,
      soloLabel: dubOnly ? 'custom background music' : speechOnly ? 'soundtrack kept under the dub' : 'music and effects',
      content: layers?.background ? <div className="clip layer-clip background" style={{ left: 0, width: '100%' }}
        title={speechOnly ? 'Music, effects and every voice outside the dialogue lines' : undefined}>
        <span>{dubOnly ? 'Custom background music' : `${speechOnly ? 'Music, effects & other voices' : 'Music & effects'} · ${separator}`}</span></div>
        : <span className="lane-empty">{layerEmpty}</span>,
    },
  ];

  const visibleTracks = dubOnly ? tracks.filter(track => track.id !== 'vocals') : tracks;
  return <section className="timeline" aria-label="Timeline">
    <div className="track-heads">
      <div className="timeline-corner"><span ref={readout}>00:00.0</span></div>
      {visibleTracks.map(({ id, name, icon: Icon, solo: layer, soloLabel }) => {
        const active = !!layer && source === layer;
        return <div className={`track-head ${active ? 'is-active' : ''}`} key={id}>
          <Icon size={14}/><span>{name}</span>
          {layer !== undefined && <button type="button" className="track-solo" disabled={!layer} aria-pressed={active}
            aria-label={active && playing ? `Pause the ${soloLabel}` : `Listen to the ${soloLabel}`}
            title={layer ? (active && playing ? 'Pause' : `Listen to the ${soloLabel}`) : 'Not available yet'}
            onClick={() => layer && solo(layer)}>
            {active && playing ? <Pause size={13}/> : <Headphones size={13}/>}
          </button>}
        </div>;
      })}
    </div>
    <div className="lanes" ref={lanes} onPointerDown={scrubStart} onPointerMove={scrubMove} onPointerUp={scrubEnd} onPointerCancel={scrubEnd}>
      <div className="ruler">{ticks.map(tick => <span key={tick} style={{ left: at(tick * 1000) }}>{format(tick)}</span>)}</div>
      {visibleTracks.map(track => <div className="lane" key={track.id}>{track.content}</div>)}
      <div className="playhead-line" ref={playhead} aria-hidden="true"/>
    </div>
  </section>;
}
