// Application wiring: binds the store, physics worker, audio engine + FX rack,
// interactive drag-and-drop canvas, live FDTD wave field, and audio visualizer.

import { physics } from '../physics/client';
import type { MetricsReport, SimulationRequest } from '../physics/client';
import { audioEngine } from '../audio/engine';
import type { StemKind } from '../audio/stems';
import { convSync, store } from '../state/store';
import type { ProjectState } from '../state/store';
import { footprintBounds, resizeFootprint } from '../state/geometry';
import type { Point2 } from '../state/geometry';
import {
  fitBounds,
  renderAudioVisualizer,
  renderViewport,
  screenToWorld,
  worldToScreen,
  type EarlyReflection,
  type RenderData,
} from '../render/viewport';

const $ = <T extends HTMLElement>(id: string): T => document.getElementById(id) as T;

const canvas = $<HTMLCanvasElement>('viewport');
const ctx = canvas.getContext('2d')!;
const vizCanvas = $<HTMLCanvasElement>('audio-viz');

let rayCache: number[][][] = [];
let earlyCache: EarlyReflection[] = [];
let fdtdInfo: { grid: Float32Array; nx: number; ny: number; dx: number; originX: number; originY: number } | null = null;
let fdtdRunning = false;
let fdtdStepping = false;
let loopEnabled = false;
let startTime = performance.now();

function resizeCanvas(): void {
  const rect = canvas.getBoundingClientRect();
  if (rect.width <= 0 || rect.height <= 0) return;
  const dpr = window.devicePixelRatio || 1;
  canvas.width = Math.floor(rect.width * dpr);
  canvas.height = Math.floor(rect.height * dpr);
  const vrect = vizCanvas.getBoundingClientRect();
  if (vrect.width > 0 && vrect.height > 0) {
    vizCanvas.width = Math.floor(vrect.width * dpr);
    vizCanvas.height = Math.floor(vrect.height * dpr);
  }
}

function currentRenderData(audioRms = 0): RenderData {
  const mode = $<HTMLSelectElement>('view-mode').value as 'floorplan' | '3d';
  const overlay = $<HTMLSelectElement>('overlay').value as RenderData['overlay'];
  return {
    mode,
    overlay,
    fdtd: fdtdInfo ?? undefined,
    rays: rayCache,
    early: earlyCache,
    timeSec: (performance.now() - startTime) / 1000,
    audioRms,
  };
}

function render(audioRms = 0): void {
  renderViewport(ctx, canvas.width, canvas.height, store.state, currentRenderData(audioRms));
}

function buildRequest(): SimulationRequest {
  const s = store.state;
  return {
    room: s.room,
    materials: s.materials,
    source: s.source,
    listener: s.listener,
    image_order: 3,
    ray_count: 4000,
    max_bounces: 200,
    max_time: 1.5,
    n_bins: 1024,
    temp_c: 20,
    humidity: 50,
    seed: 0x5eed5eed,
    sample_rate: 48000,
    crossover_freq: 300,
    modal_duration: 0.35,
    directivity: s.directivity,
  };
}

function selectedStem(): StemKind {
  return ($<HTMLSelectElement>('stem-kind')?.value as StemKind) || 'drum';
}

async function compute(playAfter = false): Promise<void> {
  const req = buildRequest();
  $('btn-run').textContent = 'Computing…';
  try {
    const { metrics, rir } = await physics.synthesize(req);
    audioEngine.setRir(rir);
    renderMetrics(metrics);
    renderFrequencyPlot(metrics);
    renderAdvisor(metrics);
    if ($<HTMLSelectElement>('overlay').value === 'fdtd') {
      await restartFdtd();
    } else {
      await loadOverlays();
    }
    if (playAfter) {
      await audioEngine.playStem(selectedStem(), loopEnabled);
    }
  } catch (err) {
    console.error(err);
    $('metrics').textContent = `Error: ${err instanceof Error ? err.message : String(err)}`;
  } finally {
    $('btn-run').textContent = '▶ Compute RIR';
  }
}

async function loadOverlays(): Promise<void> {
  const overlay = $<HTMLSelectElement>('overlay').value;
  try {
    await physics.buildRoom({ room: store.state.room, materials: store.state.materials });
    if (overlay === 'rays' || overlay === 'decay') {
      const res = await physics.traceRays({
        source: store.state.source,
        directivity: store.state.directivity,
        ray_count: 300,
        max_bounces: 16,
        max_time: 0.6,
        n_bins: 256,
        max_viz_rays: 220,
      });
      rayCache = JSON.parse(res).ray_paths as number[][][];
    }
    if (overlay !== 'none') {
      const er = await physics.earlyReflections({
        source: store.state.source,
        listener: store.state.listener,
        max_order: 2,
        directivity: store.state.directivity,
      });
      earlyCache = JSON.parse(er).reflections as EarlyReflection[];
    }
  } catch (e) {
    console.warn('[sonophile] overlay load error:', e);
  }
}

async function restartFdtd(): Promise<void> {
  fdtdRunning = false;
  try {
    await physics.buildRoom({ room: store.state.room, materials: store.state.materials });
    const summary = JSON.parse(await physics.fdtdNew({}));
    const mode = $<HTMLSelectElement>('fdtd-mode').value || 'sine';
    const freq = parseFloat($<HTMLInputElement>('fdtd-freq').value) || 260;
    await physics.fdtdExcite({
      mode,
      freq,
      x: store.state.source.x,
      y: store.state.source.y,
    });
    fdtdInfo = {
      grid: new Float32Array(summary.nx * summary.ny),
      nx: summary.nx,
      ny: summary.ny,
      dx: summary.dx,
      originX: summary.origin_x,
      originY: summary.origin_y,
    };
    fdtdRunning = true;
  } catch (e) {
    console.warn('[sonophile] FDTD start error:', e);
  }
}

function stopFdtd(): void {
  fdtdRunning = false;
  fdtdInfo = null;
  void physics.fdtdReset().catch(() => {});
}

function startRenderLoop(): void {
  const tick = () => {
    const viz = audioEngine.getVisualizerData();
    renderAudioVisualizer(vizCanvas, viz);
    const lvl = $('audio-level');
    if (lvl) {
      lvl.textContent = viz && viz.rms > 0.002 ? `${(20 * Math.log10(viz.rms)).toFixed(1)} dBFS` : 'idle';
    }
    render(viz?.rms ?? 0);

    if (fdtdRunning && !fdtdStepping && $<HTMLSelectElement>('overlay').value === 'fdtd') {
      fdtdStepping = true;
      physics
        .fdtdStep(3)
        .then((grid) => {
          if (fdtdInfo) fdtdInfo.grid = grid;
        })
        .catch(() => {})
        .finally(() => {
          fdtdStepping = false;
        });
    }
    requestAnimationFrame(tick);
  };
  requestAnimationFrame(tick);
}

function renderMetrics(m: MetricsReport): void {
  const fmt = (v: number | null, unit = '') => (v === null ? 'not measurable' : `${v.toFixed(2)}${unit}`);
  $('metrics').innerHTML = `
    <table>
      <tr><td>RT60 (T30)</td><td>${fmt(m.rt60_t30, ' s')}</td></tr>
      <tr><td>RT60 (T20)</td><td>${fmt(m.rt60_t20, ' s')}</td></tr>
      <tr><td>EDT</td><td>${fmt(m.edt, ' s')}</td></tr>
      <tr><td>C50</td><td>${fmt(m.c50, ' dB')}</td></tr>
      <tr><td>C80</td><td>${fmt(m.c80, ' dB')}</td></tr>
      <tr><td>ITDG</td><td>${fmt(m.itdg === null ? null : m.itdg * 1000, ' ms')}</td></tr>
      <tr><td>Early reflections</td><td>${m.early_reflection_count}</td></tr>
      <tr><td>Rays traced</td><td>${m.ray_count}</td></tr>
    </table>`;
}

function renderFrequencyPlot(m: MetricsReport): void {
  const c = $<HTMLCanvasElement>('freq-plot');
  const g = c.getContext('2d')!;
  g.clearRect(0, 0, c.width, c.height);
  const W = c.width, H = c.height;
  g.strokeStyle = '#243044';
  g.strokeRect(0, 0, W, H);
  if (!m.freq_hz.length) return;
  let minDb = Infinity, maxDb = -Infinity;
  for (const v of m.mag_db) { minDb = Math.min(minDb, v); maxDb = Math.max(maxDb, v); }
  const range = Math.max(1, maxDb - minDb);
  const logMin = Math.log10(Math.max(20, m.freq_hz[0]));
  const logMax = Math.log10(Math.min(20000, m.freq_hz[m.freq_hz.length - 1]));
  g.beginPath();
  for (let i = 0; i < m.freq_hz.length; i++) {
    const f = m.freq_hz[i];
    if (f < 20 || f > 20000) continue;
    const x = ((Math.log10(f) - logMin) / (logMax - logMin)) * W;
    const y = H - ((m.mag_db[i] - minDb) / range) * (H - 10) - 5;
    if (i === 0) g.moveTo(x, y); else g.lineTo(x, y);
  }
  g.strokeStyle = '#38bdf8';
  g.lineWidth = 1.6;
  g.stroke();
}

function renderAdvisor(m: MetricsReport): void {
  const hints: { text: string; ok: boolean }[] = [];
  if (!m.direct_sound_visible) {
    hints.push({ text: 'The direct sound is blocked: there is no clear line from source to listener.', ok: false });
  }
  if (m.comb_filter_warning) {
    hints.push({ text: 'Flutter echo detected — add angled or diffusive surfaces.', ok: false });
  }
  const dips = m.sbir.filter((d) => d.freq < 400);
  if (dips.length) {
    hints.push({ text: `SBIR dip near ${dips[0].freq.toFixed(0)} Hz — treat nearest boundary.`, ok: false });
  }
  const axial = m.modes.filter((mo) => mo.kind === 'Axial' && mo.freq < 120);
  if (axial.length >= 2) {
    hints.push({ text: `Low-frequency modes at ${axial.map((mo) => mo.freq.toFixed(0)).join(', ')} Hz — add bass traps.`, ok: false });
  }
  if (m.rt60_t30 !== null && m.rt60_t30 > 1.5) {
    hints.push({ text: `RT60 ${m.rt60_t30.toFixed(2)} s is long — add broadband absorption.`, ok: false });
  }
  if (m.rt60_t30 !== null && m.rt60_t30 > 0.3 && m.rt60_t30 < 1.2) {
    hints.push({ text: 'Reverberation time is balanced for a control/mixing room.', ok: true });
  }
  $('advisor').innerHTML = hints
    .map((h) => `<div class="hint${h.ok ? ' ok' : ''}">${h.text}</div>`)
    .join('');
}

function populateMaterials(): void {
  // Names can come from a loaded file or share link: set them as text, never
  // as HTML.
  const names = store.state.materials.map((m) => m.name);
  for (const id of ['mat-wall', 'mat-floor', 'mat-ceiling']) {
    const sel = $<HTMLSelectElement>(id);
    const current = Array.from(sel.options, (o) => o.textContent);
    if (current.length === names.length && current.every((n, i) => n === names[i])) continue;
    sel.replaceChildren(
      ...names.map((n, i) => {
        const opt = document.createElement('option');
        opt.value = String(i);
        opt.textContent = n;
        return opt;
      }),
    );
  }
  $<HTMLSelectElement>('mat-wall').value = String(store.state.room.wall_material);
  $<HTMLSelectElement>('mat-floor').value = String(store.state.room.floor_material);
  $<HTMLSelectElement>('mat-ceiling').value = String(store.state.room.ceiling_material);
}

function bindCanvasDrag(): void {
  let dragging: 'source' | 'listener' | null = null;
  const getPos = (e: PointerEvent) => {
    const rect = canvas.getBoundingClientRect();
    const dpr = window.devicePixelRatio || 1;
    return [(e.clientX - rect.left) * dpr, (e.clientY - rect.top) * dpr] as [number, number];
  };
  canvas.addEventListener('pointerdown', (e) => {
    if ($<HTMLSelectElement>('view-mode').value !== 'floorplan') return;
    const [px, py] = getPos(e);
    const b = fitBounds(store.state);
    const [sx, sy] = worldToScreen(store.state.source.x, store.state.source.y, b, canvas.width, canvas.height);
    const [lx, ly] = worldToScreen(store.state.listener.x, store.state.listener.y, b, canvas.width, canvas.height);
    if (Math.hypot(px - sx, py - sy) < 28) dragging = 'source';
    else if (Math.hypot(px - lx, py - ly) < 28) dragging = 'listener';
  });
  canvas.addEventListener('pointermove', (e) => {
    if (!dragging) return;
    const [px, py] = getPos(e);
    const b = fitBounds(store.state);
    const [wx, wy] = screenToWorld(px, py, b, canvas.width, canvas.height);
    const cx = Math.max(b.minX + 0.15, Math.min(b.maxX - 0.15, wx));
    const cy = Math.max(b.minY + 0.15, Math.min(b.maxY - 0.15, wy));
    store.commit((s) => {
      if (dragging === 'source') { s.source.x = +cx.toFixed(2); s.source.y = +cy.toFixed(2); }
      else { s.listener.x = +cx.toFixed(2); s.listener.y = +cy.toFixed(2); }
    }, { coalesce: `canvas-${dragging}` });
  });
  window.addEventListener('pointerup', () => {
    if (dragging === 'source' && fdtdRunning) {
      const mode = $<HTMLSelectElement>('fdtd-mode').value || 'sine';
      const freq = parseFloat($<HTMLInputElement>('fdtd-freq').value) || 260;
      void physics.fdtdExcite({ mode, freq, x: store.state.source.x, y: store.state.source.y });
    }
    dragging = null;
    store.endGesture();
  });
}

/** Show a size on a slider, widening its range if a loaded room exceeds it. */
function sizeSlider(id: string, size: number): void {
  const el = $<HTMLInputElement>(id);
  if (size > parseFloat(el.max)) el.max = String(Math.ceil(size));
  if (size < parseFloat(el.min)) el.min = String(Math.floor(size * 10) / 10);
  el.value = String(+size.toFixed(2));
}

function isAxisRect(p: readonly Point2[]): boolean {
  const b = footprintBounds(p);
  return p.every((q) => (q.x === b.minX || q.x === b.maxX) && (q.y === b.minY || q.y === b.maxY));
}

function bindUI(): void {
  store.subscribe((s) => {
    $<HTMLInputElement>('src-x').value = String(s.source.x);
    $<HTMLInputElement>('src-y').value = String(s.source.y);
    $<HTMLInputElement>('lst-x').value = String(s.listener.x);
    $<HTMLInputElement>('lst-y').value = String(s.listener.y);
    const fb = footprintBounds(s.room.floorplan);
    sizeSlider('room-w', fb.width);
    sizeSlider('room-d', fb.depth);
    const n = s.room.floorplan.length;
    $('room-size').textContent = n === 4 && isAxisRect(s.room.floorplan)
      ? `${fb.width.toFixed(1)} × ${fb.depth.toFixed(1)} m`
      : `${n}-sided room, bounding box ${fb.width.toFixed(1)} × ${fb.depth.toFixed(1)} m (scaled proportionally)`;
    $<HTMLInputElement>('room-h').value = String(s.room.height);
    $<HTMLSelectElement>('directivity').value = s.directivity;
    populateMaterials();
    $<HTMLInputElement>('drywet').value = String(s.conv.wet);
    $<HTMLInputElement>('predelay').value = String(s.conv.predelayMs);
    $<HTMLInputElement>('damping').value = String(s.conv.damping);
    $<HTMLInputElement>('width').value = String(s.conv.width);
    $<HTMLButtonElement>('btn-undo').disabled = !store.canUndo();
    $<HTMLButtonElement>('btn-redo').disabled = !store.canRedo();
  });
  // Every state change (slider, undo/redo, A/B snapshot, opened file, share
  // link) reaches the convolution engine through this one listener.
  store.subscribe(convSync((c) => audioEngine.setParams(c)));

  const range = (id: string, fn: (v: number) => void) => {
    $(id).addEventListener('input', (e) => fn(parseFloat((e.target as HTMLInputElement).value)));
  };
  // An undoable slider: one drag (all its input ticks) is one undo step.
  const field = (id: string, mutate: (s: ProjectState, v: number) => void) => {
    range(id, (v) => store.commit((s) => mutate(s, v), { coalesce: id }));
    $(id).addEventListener('change', () => store.endGesture());
  };

  field('src-x', (s, v) => { s.source.x = v; });
  field('src-y', (s, v) => { s.source.y = v; });
  field('lst-x', (s, v) => { s.listener.x = v; });
  field('lst-y', (s, v) => { s.listener.y = v; });

  // Width/depth set the bounding box; any polygon is stretched about its centre.
  field('room-w', (s, v) => { s.room.floorplan = resizeFootprint(s.room.floorplan, 'width', v); });
  field('room-d', (s, v) => { s.room.floorplan = resizeFootprint(s.room.floorplan, 'depth', v); });
  field('room-h', (s, v) => { s.room.height = v; });

  $<HTMLSelectElement>('mat-wall').addEventListener('change', (e) =>
    store.commit((s) => { s.room.wall_material = parseInt((e.target as HTMLSelectElement).value); }));
  $<HTMLSelectElement>('mat-floor').addEventListener('change', (e) =>
    store.commit((s) => { s.room.floor_material = parseInt((e.target as HTMLSelectElement).value); }));
  $<HTMLSelectElement>('mat-ceiling').addEventListener('change', (e) =>
    store.commit((s) => { s.room.ceiling_material = parseInt((e.target as HTMLSelectElement).value); }));

  $('directivity').addEventListener('change', (e) =>
    store.commit((s) => { s.directivity = (e.target as HTMLSelectElement).value; }));

  // Convolution params: undoable like everything else; the convSync listener
  // above forwards them to the engine.
  field('drywet', (s, v) => { s.conv.dry = 1 - v; s.conv.wet = v; });
  field('predelay', (s, v) => { s.conv.predelayMs = v; });
  field('damping', (s, v) => { s.conv.damping = v; });
  field('width', (s, v) => { s.conv.width = v; });

  // Audio FX Rack
  range('fx-eq-low', (v) => audioEngine.setFx({ eqLowDb: v }));
  range('fx-eq-mid', (v) => audioEngine.setFx({ eqMidDb: v }));
  range('fx-eq-high', (v) => audioEngine.setFx({ eqHighDb: v }));
  range('fx-delay-mix', (v) => audioEngine.setFx({ delayMix: v }));
  range('fx-delay-time', (v) => audioEngine.setFx({ delayTimeMs: v }));
  range('fx-delay-fb', (v) => audioEngine.setFx({ delayFeedback: v }));
  range('fx-chorus', (v) => audioEngine.setFx({ chorusDepth: v }));
  range('fx-warmth', (v) => audioEngine.setFx({ warmth: v }));

  // Push initial FX rack values
  audioEngine.setFx({ delayMix: 0.15, delayTimeMs: 240, delayFeedback: 0.32, chorusDepth: 0.2, warmth: 0.15 });

  // FDTD live controls
  $('fdtd-mode').addEventListener('change', () => void restartFdtd());
  range('fdtd-freq', (v) => {
    $('fdtd-freq-val').textContent = `${Math.round(v)} Hz`;
    if (fdtdRunning) {
      void physics.fdtdExcite({
        mode: $<HTMLSelectElement>('fdtd-mode').value || 'sine',
        freq: v,
        x: store.state.source.x,
        y: store.state.source.y,
      });
    }
  });
  $('btn-pulse').addEventListener('click', async () => {
    $<HTMLSelectElement>('overlay').value = 'fdtd';
    await restartFdtd();
    await physics.fdtdExcite({ mode: 'impulse', freq: 260, x: store.state.source.x, y: store.state.source.y });
  });

  // Toolbar actions
  $('btn-run').addEventListener('click', () => void compute());
  $('btn-play').addEventListener('click', async () => {
    await audioEngine.ensure();
    await audioEngine.playStem(selectedStem(), loopEnabled);
  });
  $('btn-loop').addEventListener('click', () => {
    loopEnabled = !loopEnabled;
    $('btn-loop').classList.toggle('active', loopEnabled);
  });
  $('btn-stop').addEventListener('click', () => audioEngine.stopStem());
  $('btn-mic').addEventListener('click', async () => {
    try {
      const on = await audioEngine.toggleMic();
      $('btn-mic').classList.toggle('active', on);
    } catch (err) {
      projectStatus(`No microphone: ${err instanceof Error ? err.message : String(err)}`, true);
    }
  });
  $('btn-export').addEventListener('click', async () => {
    const format = $<HTMLSelectElement>('export-format').value;
    const channels = $<HTMLSelectElement>('export-channels').value;
    try {
      const bytes = await physics.exportWav(format, channels);
      const blob = new Blob([bytes as unknown as ArrayBuffer], { type: 'audio/wav' });
      const a = document.createElement('a');
      a.href = URL.createObjectURL(blob);
      a.download = `sonophile-rir-${channels}-${format}.wav`;
      a.click();
      setTimeout(() => URL.revokeObjectURL(a.href), 0);
    } catch (err) {
      projectStatus(`Could not export: ${err instanceof Error ? err.message : String(err)}`, true);
    }
  });

  // Project files and share links.
  $('btn-save').addEventListener('click', () => {
    const blob = new Blob([store.toJSON()], { type: 'application/json' });
    const a = document.createElement('a');
    a.href = URL.createObjectURL(blob);
    a.download = 'sonophile-project.json';
    a.click();
    setTimeout(() => URL.revokeObjectURL(a.href), 0);
  });
  $('btn-open').addEventListener('click', () => $<HTMLInputElement>('project-file').click());
  $<HTMLInputElement>('project-file').addEventListener('change', async (e) => {
    const input = e.target as HTMLInputElement;
    const file = input.files?.[0];
    input.value = '';
    if (!file) return;
    const res = store.fromJSON(await file.text());
    if (res.ok) {
      projectStatus(`Opened ${file.name}`);
      await afterProjectLoad();
    } else {
      projectStatus(`Could not open ${file.name}: ${res.error}`, true);
    }
  });
  $('btn-share').addEventListener('click', async () => {
    const link = store.toURL();
    history.replaceState(null, '', link);
    try {
      await navigator.clipboard.writeText(link);
      projectStatus('Share link copied');
    } catch {
      projectStatus('Share link is in the address bar');
    }
  });

  $('btn-snapshot-a').addEventListener('click', () => store.captureSnapshot('A'));
  $('btn-snapshot-b').addEventListener('click', () => store.captureSnapshot('B'));
  $('btn-compare').addEventListener('click', async () => {
    store.loadSnapshot('A');
    await compute();
    store.loadSnapshot('B');
    await compute();
  });
  $('btn-undo').addEventListener('click', () => store.undo());
  $('btn-redo').addEventListener('click', () => store.redo());
  // Ctrl/Cmd+Z undoes, Ctrl/Cmd+Shift+Z or Ctrl+Y redoes (not while typing).
  window.addEventListener('keydown', (e) => {
    if (!(e.ctrlKey || e.metaKey) || e.altKey) return;
    const t = e.target as HTMLElement | null;
    if (t && (t.tagName === 'TEXTAREA' || (t.tagName === 'INPUT' && (t as HTMLInputElement).type !== 'range'))) return;
    const k = e.key.toLowerCase();
    if (k === 'z' && !e.shiftKey) { e.preventDefault(); store.undo(); }
    else if ((k === 'z' && e.shiftKey) || k === 'y') { e.preventDefault(); store.redo(); }
  });

  $('overlay').addEventListener('change', async () => {
    stopFdtd();
    if ($<HTMLSelectElement>('overlay').value === 'fdtd') await restartFdtd();
    else await loadOverlays();
  });

  bindCanvasDrag();
  window.addEventListener('resize', () => resizeCanvas());
}

function projectStatus(text: string, error = false): void {
  const el = $('project-status');
  el.textContent = text;
  el.classList.toggle('error', error);
}

/** Push a freshly loaded project into the audio engine and recompute. */
async function afterProjectLoad(): Promise<void> {
  await compute(false);
}

export async function initApp(): Promise<void> {
  resizeCanvas();
  populateMaterials();
  // A share link replaces the default project before anything is computed.
  const shared = store.fromURL();
  if (shared && !shared.ok) projectStatus(`Share link ignored: ${shared.error}`, true);
  else if (shared) projectStatus('Loaded shared project');
  bindUI();
  startRenderLoop();
  // Auto-compute initial RIR & launch FDTD wave field immediately on startup.
  await compute(false);
}
