import { createRoot } from 'react-dom/client';
import { isTauri } from '@tauri-apps/api/core';
import { App } from './App';
import { api, type Appearance } from './api';
import './styles.css';
import './dark.css';

async function start() {
  const appearance: Appearance = isTauri() ? await api.appearance().catch(() => 'light' as const) : 'light';
  document.documentElement.dataset.appearance = appearance;
  createRoot(document.getElementById('root')!).render(<App initialAppearance={appearance}/>);
}

void start();
