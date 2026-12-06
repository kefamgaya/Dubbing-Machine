import { useEffect, useId, useRef, useState } from 'react';
import { Cpu, X } from 'lucide-react';
import { api, type SystemUsage as Usage } from './api';

function gib(bytes: number) {
  return (bytes / 1024 ** 3).toFixed(1);
}

export function SystemUsage() {
  const [open, setOpen] = useState(false);
  const [stats, setStats] = useState<Usage>();
  const [error, setError] = useState(false);
  const root = useRef<HTMLDivElement>(null);
  const panel = useRef<HTMLDivElement>(null);
  const trigger = useRef<HTMLButtonElement>(null);
  const panelId = useId();
  const titleId = useId();

  useEffect(() => {
    if (!open) return;
    let active = true;
    let sampling = false;
    panel.current?.focus();
    async function sample() {
      if (sampling) return;
      sampling = true;
      try {
        const usage = await api.systemUsage();
        if (active) { setStats(usage); setError(false); }
      } catch {
        if (active) setError(true);
      } finally {
        sampling = false;
      }
    }
    function outside(event: PointerEvent) {
      if (event.target instanceof Node && !root.current?.contains(event.target)) setOpen(false);
    }
    function escape(event: KeyboardEvent) {
      if (event.key !== 'Escape') return;
      setOpen(false);
      trigger.current?.focus();
    }
    void sample();
    const timer = window.setInterval(() => void sample(), 1000);
    document.addEventListener('pointerdown', outside);
    document.addEventListener('keydown', escape);
    return () => {
      active = false;
      window.clearInterval(timer);
      document.removeEventListener('pointerdown', outside);
      document.removeEventListener('keydown', escape);
    };
  }, [open]);

  const cpu = stats?.cpu_percent ?? null;
  const ram = stats && stats.total_memory > 0
    ? Math.min(100, 100 * stats.used_memory / stats.total_memory) : null;
  return <div className="system-anchor" ref={root}>
    <button ref={trigger} type="button" className="system-toggle" aria-label="System usage"
      aria-haspopup="dialog" aria-expanded={open} aria-controls={panelId} onClick={() => {
        if (!open) { setStats(undefined); setError(false); }
        setOpen(!open);
      }}><Cpu size={22}/></button>
    {open && <div className="system-popover" role="dialog" aria-labelledby={titleId} id={panelId} ref={panel} tabIndex={-1}>
      <div className="system-title"><h2 id={titleId}>System usage</h2>
        <button className="icon-button" aria-label="Close system usage" onClick={() => {
          setOpen(false); trigger.current?.focus();
        }}><X size={16}/></button>
      </div>
      {error ? <p role="status">System usage is temporarily unavailable.</p> : <>
        <div className="system-metric"><span>CPU</span><strong>{cpu === null ? 'Measuring…' : `${Math.round(cpu)}%`}</strong></div>
        <progress aria-label="CPU usage" value={cpu ?? undefined} max={100}/>
        <div className="system-metric"><span>RAM</span><strong>{ram === null || !stats ? 'Measuring…' : `${gib(stats.used_memory)} / ${gib(stats.total_memory)} GiB`}</strong></div>
        <progress aria-label="RAM usage" value={ram ?? undefined} max={100}/>
        {stats?.gpus.length ? stats.gpus.map((gpu, index) => <div className="system-gpu" key={`${gpu.name}-${index}`}>
          <div className="system-metric"><span title={gpu.name}>{gpu.name}</span><strong>{Math.round(gpu.percent)}%</strong></div>
          <progress aria-label={`${gpu.name} usage`} value={gpu.percent} max={100}/>
        </div>) : <div className="system-metric system-gpu"><span>GPU</span><strong>{stats ? 'Unavailable' : 'Measuring…'}</strong></div>}
      </>}
    </div>}
  </div>;
}
