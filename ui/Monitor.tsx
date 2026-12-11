import { useEffect, useRef, useState, type KeyboardEvent, type MutableRefObject, type PointerEvent } from 'react';
import {
  AudioLines, ExternalLink, LoaderCircle, Maximize, Music, Pause, Play, RotateCcw, RotateCw, Video, Volume2, VolumeX,
} from 'lucide-react';
import { api, asset, type Detail } from './api';

/** What the monitor plays: the video's own audio or one separated layer. */
export type Source = 'original' | 'vocals' | 'background' | 'dubbed';
/** A one-off command for the monitor; a new nonce runs it again. */
export interface MonitorRequest { nonce: number; ms?: number; play?: boolean; pause?: boolean }
/** Direct playback control for high-frequency callers such as timeline scrubbing. */
export interface MonitorController { seek: (ms: number) => void }

const labels: Record<Source, string> = { original: 'Original', vocals: 'Vocals', background: 'Music & FX', dubbed: 'Dubbed' };
const unavailable: Record<Source, string> = {
  original: 'The original video is missing',
  vocals: 'Separate the audio to hear the vocals on their own',
  background: 'Separate the audio to hear the music and effects on their own',
  dubbed: 'Render the dub to watch it here',
};

export function sourceUrls(detail: Detail): Record<Source, string | null> {
  return {
    original: detail.original,
    vocals: detail.layers?.vocals ?? null,
    background: detail.layers?.background ?? null,
    dubbed: detail.export,
  };
}

export function clock(seconds: number, tenths = false) {
  const safe = Number.isFinite(seconds) ? Math.max(0, seconds) : 0;
  const minutes = Math.floor(safe / 60).toString().padStart(2, '0');
  const rest = safe % 60;
  return `${minutes}:${(tenths ? rest.toFixed(1).padStart(4, '0') : Math.floor(rest).toString().padStart(2, '0'))}`;
}

/**
 * The project monitor. The video is the clock; a separated layer plays in a
 * hidden audio element kept in sync, with the video muted, so you can solo the
 * vocals or the music and effects against the picture before dubbing.
 */
export function Monitor({ detail, source, setSource, request, onTime, onPlay, onPlayingChange, controller }: {
  detail: Detail;
  source: Source;
  setSource: (source: Source) => void;
  request: MonitorRequest | null;
  controller?: MutableRefObject<MonitorController | null>;
  onTime: (ms: number) => void;
  /** Reports whether the monitor is playing, so callers can label their controls. */
  onPlayingChange?: (playing: boolean) => void;
  onPlay: () => void;
}) {
  const urls = sourceUrls(detail);
  const selected: Source = urls[source] ? source : 'original';
  const kind = selected === 'dubbed' ? 'dubbed' : 'original';
  const layer = selected === 'vocals' || selected === 'background' ? urls[selected] : null;
  const [proxies, setProxies] = useState<Record<string, string>>({});
  const originalUrl = kind === 'dubbed' ? detail.export! : detail.original;
  const videoUrl = proxies[originalUrl] ?? originalUrl;
  const video = useRef<HTMLVideoElement>(null);
  const audio = useRef<HTMLAudioElement>(null);
  const monitor = useRef<HTMLDivElement>(null);
  const bar = useRef<HTMLDivElement>(null);
  const position = useRef({ time: 0, playing: false });
  const attempted = useRef(new Set<string>());
  const timeHandler = useRef(onTime);
  timeHandler.current = onTime;
  const playingHandler = useRef(onPlayingChange);
  playingHandler.current = onPlayingChange;
  const [playing, setPlaying] = useState(false);
  const [time, setTime] = useState(0);
  const [length, setLength] = useState(detail.summary.duration_ms / 1000);
  const [volume, setVolume] = useState(1);
  const [muted, setMuted] = useState(false);
  const [buffering, setBuffering] = useState(false);
  const [preparing, setPreparing] = useState(false);
  const [failure, setFailure] = useState('');
  const [layerFailure, setLayerFailure] = useState('');
  const [openError, setOpenError] = useState('');
  const scrubbing = useRef(false);

  function publish(seconds: number) {
    position.current.time = seconds;
    setTime(seconds);
    timeHandler.current(seconds * 1000);
  }

  function syncLayer(force = false) {
    const v = video.current;
    const a = audio.current;
    if (!v || !a || !layer || a.readyState === 0) return;
    if (force || Math.abs(a.currentTime - v.currentTime) > 0.2) a.currentTime = v.currentTime;
    a.playbackRate = v.playbackRate;
    if (v.paused || v.ended) a.pause();
    else if (a.paused) void a.play().catch(() => {});
  }

  useEffect(() => {
    const v = video.current;
    const a = audio.current;
    if (v) { v.volume = volume; v.muted = muted || !!layer; }
    if (a) { a.volume = volume; a.muted = muted; }
    if (!layer) a?.pause();
  }, [volume, muted, layer]);

  useEffect(() => { setLayerFailure(''); }, [layer]);
  useEffect(() => { playingHandler.current?.(playing); }, [playing]);

  useEffect(() => {
    if (!playing) return;
    let frame = 0;
    let last = -1;
    const tick = () => {
      const v = video.current;
      if (v && !scrubbing.current) {
        if (Math.abs(v.currentTime - last) >= 0.04) {
          last = v.currentTime;
          publish(v.currentTime);
        }
        syncLayer();
      }
      frame = requestAnimationFrame(tick);
    };
    frame = requestAnimationFrame(tick);
    return () => cancelAnimationFrame(frame);
  // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [playing, layer]);

  useEffect(() => {
    const v = video.current;
    if (!request || !v) return;
    if (request.ms !== undefined) {
      const seconds = request.ms / 1000;
      v.currentTime = seconds;
      publish(seconds);
      syncLayer(true);
    }
    if (request.pause) v.pause();
    if (request.play) {
      position.current.playing = true;
      monitor.current?.scrollIntoView({ block: 'nearest', behavior: 'smooth' });
      void v.play().catch(() => {});
    }
  // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [request?.nonce]);

  function seek(seconds: number) {
    const v = video.current;
    const target = Math.min(Math.max(0, seconds), length || 0);
    if (v) v.currentTime = target;
    publish(target);
    syncLayer(true);
  }

  useEffect(() => {
    if (controller) controller.current = { seek: ms => seek(ms / 1000) };
  });

  function toggle() {
    const v = video.current;
    if (!v || failure || preparing) return;
    if (v.paused || v.ended) void v.play().catch(() => {});
    else v.pause();
  }

  function seekFromPointer(event: PointerEvent<HTMLDivElement>) {
    const rect = bar.current?.getBoundingClientRect();
    if (!rect || rect.width <= 0) return;
    seek(((event.clientX - rect.left) / rect.width) * length);
  }

  async function fallback() {
    if (attempted.current.has(originalUrl)) {
      setFailure('This video couldn’t play inside the app. Open it in your system player.');
      return;
    }
    attempted.current.add(originalUrl);
    setPreparing(true);
    try {
      const url = await api.preparePreview(detail.summary.id, kind === 'dubbed');
      setProxies(previous => ({ ...previous, [originalUrl]: url }));
    } catch {
      setFailure('A playable preview couldn’t be prepared. Open the video in your system player.');
    } finally {
      setPreparing(false);
    }
  }

  function fullscreen() {
    const element = monitor.current as (HTMLDivElement & { webkitRequestFullscreen?: () => void }) | null;
    if (document.fullscreenElement) void document.exitFullscreen().catch(() => {});
    else if (element?.requestFullscreen) void element.requestFullscreen().catch(() => {});
    else element?.webkitRequestFullscreen?.();
  }

  function onKey(event: KeyboardEvent<HTMLDivElement>) {
    const target = event.target as HTMLElement;
    if (target.closest('input, textarea, select')) return;
    if (event.key === ' ' && target === event.currentTarget) { event.preventDefault(); toggle(); }
    if (event.key === 'ArrowLeft' && !target.closest('button')) { event.preventDefault(); seek(time - 5); }
    if (event.key === 'ArrowRight' && !target.closest('button')) { event.preventDefault(); seek(time + 5); }
  }

  const dubOnly = detail.soundtrack_mode === 'dub_only';
  const names = dubOnly ? { ...labels, background: 'Music' } : detail.layers?.dialogue_only ? { ...labels, vocals: 'Speech' } : labels;
  const percent = length > 0 ? Math.min(100, (time / length) * 100) : 0;
  const segments = detail.transcript ?? [];
  return <div className="monitor" ref={monitor} tabIndex={-1} onKeyDown={onKey}>
    <div className="preview-toolbar">
      <span><Video size={17}/> Monitor</span>
      <div className="source-switch" role="group" aria-label="What to play">
        {(Object.keys(names) as Source[]).filter(item => !dubOnly || item !== 'vocals').map(item => <button key={item} type="button" disabled={!urls[item]}
          aria-pressed={selected === item} title={urls[item] ? `Play ${names[item].toLowerCase()}` : unavailable[item]}
          onClick={() => { setOpenError(''); setFailure(''); setSource(item); }}>
          {item === 'vocals' ? <AudioLines size={15}/> : item === 'background' ? <Music size={15}/> : null}{names[item]}
        </button>)}
        <button type="button" aria-label={`Open the ${kind} video in your system player`} title="Open in system player" onClick={() => {
          setOpenError('');
          void api.openVideo(detail.summary.id, kind === 'dubbed').catch(error => setOpenError(String(error)));
        }}><ExternalLink size={16}/></button>
      </div>
    </div>
    {openError && <p className="error monitor-error" role="alert">{openError}</p>}
    <div className="video-stage" onClick={event => { if (event.target === video.current) toggle(); }}>
      {failure || preparing ? <div className="preview-fallback" role="status">
        {preparing ? <LoaderCircle className="spin" size={28}/> : <Video size={28}/>}
        <p>{failure || 'Preparing a playable preview of this video…'}</p>
        {failure && <button className="button secondary" onClick={() => void api.openVideo(detail.summary.id, kind === 'dubbed').catch(error => setOpenError(String(error)))}>
          <ExternalLink size={16}/> Open in system player
        </button>}
      </div> : <>
        <video key={videoUrl} ref={video} src={videoUrl} playsInline preload="auto"
          poster={detail.summary.thumbnail ? asset(detail.summary.thumbnail) : undefined}
          onLoadedMetadata={event => {
            const v = event.currentTarget;
            if (Number.isFinite(v.duration) && v.duration > 0) setLength(v.duration);
            v.muted = muted || !!layer;
            v.volume = volume;
            if (position.current.time > 0) v.currentTime = Math.min(position.current.time, v.duration || position.current.time);
            if (position.current.playing) void v.play().catch(() => {});
          }}
          onPlay={() => { position.current.playing = true; setPlaying(true); onPlay(); syncLayer(true); }}
          onPause={() => { position.current.playing = false; setPlaying(false); audio.current?.pause(); publish(video.current?.currentTime ?? 0); }}
          onEnded={() => { position.current.playing = false; setPlaying(false); audio.current?.pause(); }}
          onSeeked={() => { if (!scrubbing.current) publish(video.current?.currentTime ?? 0); syncLayer(true); }}
          onRateChange={() => syncLayer(true)}
          onWaiting={() => setBuffering(true)}
          onPlaying={() => setBuffering(false)}
          onCanPlay={() => setBuffering(false)}
          onError={() => void fallback()}/>
        {layer && <span className="monitor-badge">{selected === 'vocals' ? <AudioLines size={14}/> : <Music size={14}/>}
          {selected === 'vocals' ? 'Vocals only' : dubOnly ? 'Custom background music' : 'Music and effects only'}</span>}
        {buffering && playing && <span className="monitor-buffering" aria-hidden="true"><LoaderCircle className="spin" size={30}/></span>}
      </>}
      <audio ref={audio} src={layer ?? undefined} preload="auto"
        onLoadedMetadata={() => syncLayer(true)}
        onError={() => { if (layer) setLayerFailure('This audio layer couldn’t play. Run the separation again to rebuild it.'); }}/>
    </div>
    {layerFailure && <p className="error monitor-error" role="alert">{layerFailure}</p>}
    <div className="transport">
      <div className="scrubber" ref={bar} role="slider" tabIndex={0} aria-label="Playback position"
        aria-valuemin={0} aria-valuemax={Math.round(length)} aria-valuenow={Math.round(time)} aria-valuetext={`${clock(time)} of ${clock(length)}`}
        onPointerDown={event => { scrubbing.current = true; event.currentTarget.setPointerCapture(event.pointerId); seekFromPointer(event); }}
        onPointerMove={event => { if (scrubbing.current) seekFromPointer(event); }}
        onPointerUp={event => { scrubbing.current = false; event.currentTarget.releasePointerCapture(event.pointerId); }}
        onPointerCancel={() => { scrubbing.current = false; }}
        onKeyDown={event => {
          if (event.key === 'Home') { event.preventDefault(); seek(0); }
          if (event.key === 'End') { event.preventDefault(); seek(length); }
        }}>
        <div className="scrubber-track">
          {length > 0 && segments.map(line => <i key={line.id} className="scrubber-marker"
            style={{ left: `${(line.start_ms / 1000 / length) * 100}%`, width: `${Math.max(0.3, ((line.end_ms - line.start_ms) / 1000 / length) * 100)}%` }}/>)}
          <span className="scrubber-fill" style={{ width: `${percent}%` }}/>
        </div>
        <span className="playhead" style={{ left: `${percent}%` }}/>
      </div>
      <div className="transport-row">
        <button type="button" className="transport-button" aria-label="Back 5 seconds" title="Back 5 s (←)" onClick={() => seek(time - 5)}><RotateCcw size={17}/></button>
        <button type="button" className="transport-button play" aria-label={playing ? 'Pause' : 'Play'} title={playing ? 'Pause (Space)' : 'Play (Space)'}
          disabled={!!failure || preparing} onClick={toggle}>{playing ? <Pause size={19} fill="currentColor"/> : <Play size={19} fill="currentColor"/>}</button>
        <button type="button" className="transport-button" aria-label="Forward 5 seconds" title="Forward 5 s (→)" onClick={() => seek(time + 5)}><RotateCw size={17}/></button>
        <span className="transport-time"><strong>{clock(time, true)}</strong> / {clock(length)}</span>
        <span className="transport-source">{names[selected]}</span>
        <div className="transport-volume">
          <button type="button" className="transport-button" aria-label={muted ? 'Unmute' : 'Mute'} onClick={() => setMuted(value => !value)}>
            {muted || volume === 0 ? <VolumeX size={17}/> : <Volume2 size={17}/>}
          </button>
          <input type="range" min={0} max={1} step={0.05} value={muted ? 0 : volume} aria-label="Volume"
            onChange={event => { setVolume(Number(event.target.value)); setMuted(false); }}/>
        </div>
        <button type="button" className="transport-button" aria-label="Full screen" title="Full screen"
          onClick={fullscreen}>
          <Maximize size={16}/>
        </button>
      </div>
    </div>
  </div>;
}
