import * as THREE from 'three';
import { OrbitControls } from 'three/addons/controls/OrbitControls.js';
import { GLTFLoader } from 'three/addons/loaders/GLTFLoader.js';

const $ = (id) => document.getElementById(id);
const el = (tag, props = {}, ...kids) => { const e = Object.assign(document.createElement(tag), props); e.append(...kids); return e; };
const time = (s) => `${Math.floor(s / 60)}:${String(Math.floor(s % 60)).padStart(2, '0')}`;
const note = (t = '') => { $('note').textContent = t; };
const button = (textContent, onclick) => el('button', { className: 'play', textContent, onclick });
const link = (file, text = 'Download GLB') => el('a', { href: file, download: '', textContent: text });
function check(text, checked, change) {
  const c = el('input', { type: 'checkbox', checked });
  c.onchange = () => change(c.checked);
  return el('label', {}, c, text);
}

const M = await fetch('manifest.json').then((r) => r.json());
const KINDS = { characters: 'Characters', arenas: 'Arenas', music: 'Music', sounds: 'Sound effects', voices: 'Voices', vfx: 'VFX', pictures: '2D', movies: 'Movies' };
// the flipbooks and sheets of effects belong to the effects
if (M.pictures) {
  M.vfx = [...(M.vfx ?? []), ...M.pictures.filter((p) => p.kind === 'Effects').map((p) => ({ ...p, kind: 'Sprite sheets' }))];
  M.pictures = M.pictures.filter((p) => p.kind !== 'Effects');
}
const by = (list, key) => list?.sort((a, b) => key(a).localeCompare(key(b)));
for (const k of ['sounds', 'vfx', 'pictures']) by(M[k], (r) => r.kind);
// one entry for each speaker, the languages side by side
if (M.voices) {
  const who = new Map();
  for (const v of M.voices) {
    if (!who.has(v.who)) who.set(v.who, new Map());
    const lines = who.get(v.who);
    if (!lines.has(v.name)) lines.set(v.name, {});
    lines.get(v.name)[v.language] = v;
  }
  M.voices = [...who].map(([name, lines]) => ({ name, lines: [...lines] }));
}

// ---------------------------------------------------------------- 3D
const BACK = '#74828f';
const renderer = new THREE.WebGLRenderer({ canvas: $('stage'), antialias: true });
const scene = new THREE.Scene();
scene.background = new THREE.Color(BACK);
const camera = new THREE.PerspectiveCamera(40, 1, 0.05, 3000);
const orbit = new OrbitControls(camera, $('stage'));
scene.add(new THREE.HemisphereLight('#ffffff', '#8a8f98', 2.4));
const sun = new THREE.DirectionalLight('#ffffff', 1.6);
sun.position.set(2, 4, 3);
scene.add(sun);
const grid = new THREE.GridHelper(10, 10, '#4c5965', '#62707d');
scene.add(grid);
const loader = new GLTFLoader(), pictures = new THREE.TextureLoader();

let models = [], mixers = [], action = null, follow = null, extra = [], loading = 0;
const timer = new THREE.Timer();
const state = { playing: true, speed: 1, follow: true, language: 'J' };
window.viewer = { renderer, scene, camera, orbit, state, get models() { return models; }, get action() { return action; } }; // for the console

const each = (root, f) => root.traverse((o) => { if (o.isMesh) f(o, o.material); });

function free(root) {
  root.removeFromParent();
  each(root, (o, m) => { o.geometry.dispose(); m.map?.dispose(); m.dispose(); });
}

function clear() {
  loading++;
  mixers.forEach((m) => m.stopAllAction());
  models.forEach(free);
  extra.forEach((t) => t.dispose());
  models = []; mixers = []; extra = [];
  action = follow = null;
  scene.background.set(BACK);
}

/** Loads a file into the scene unless another was chosen meanwhile. */
async function load(file) {
  const mine = loading;
  note('Loading…');
  try {
    const g = await loader.loadAsync(file);
    if (mine !== loading) { free(g.scene); return null; }
    let order = 0;
    each(g.scene, (o, m) => {
      o.frustumCulled = !o.isSkinnedMesh;
      o.renderOrder = order++; // the game draws see-through surfaces in file order
      if (m.transparent) m.depthWrite = false;
      if (m.map) m.map.anisotropy = 8;
    });
    scene.add(g.scene);
    models.push(g.scene);
    mixers.push(new THREE.AnimationMixer(g.scene));
    note();
    return g;
  } catch (e) {
    if (mine === loading) note(`${file} did not load: ${e.message}`);
    return null;
  }
}

function resize() {
  const { clientWidth: w, clientHeight: h } = $('main');
  if (!w || !h) return;
  renderer.setPixelRatio(Math.min(devicePixelRatio, 2));
  renderer.setSize(w, h, false);
  camera.aspect = w / h;
  camera.updateProjectionMatrix();
}
new ResizeObserver(resize).observe($('main'));

const at = new THREE.Vector3(), last = new THREE.Vector3();
renderer.setAnimationLoop(() => {
  const dt = timer.update().getDelta();
  if ($('flat').childNodes.length) return;
  if (state.playing) mixers.forEach((m) => m.update(dt * state.speed));
  if (follow) {
    follow.getWorldPosition(at);
    if (state.follow) { const d = at.clone().sub(last); d.y = 0; orbit.target.add(d); camera.position.add(d); }
    last.copy(at);
  }
  if (action && state.playing && $('at')) $('at').value = action.time / action.getClip().duration;
  orbit.update();
  renderer.render(scene, camera);
});

function look(from, to) { camera.position.set(...from); orbit.target.set(...to); orbit.update(); }

function frame(root) {
  const box = new THREE.Box3().setFromObject(root), mid = box.getCenter(new THREE.Vector3());
  const r = Math.max(0.3, box.getSize(new THREE.Vector3()).length() / 2);
  look([mid.x + r, mid.y + r, mid.z + r * 2.2], mid.toArray());
}

function transport(change) {
  const play = el('button', { className: 'play' });
  const paint = () => { play.textContent = state.playing ? 'Pause' : 'Play'; };
  play.onclick = () => { state.playing = !state.playing; paint(); };
  const pos = el('input', { type: 'range', id: 'at', min: 0, max: 1, step: 0.001, value: 0, ariaLabel: 'Position in the motion' });
  pos.oninput = () => { state.playing = false; paint(); change?.(+pos.value); };
  const speed = el('select', { ariaLabel: 'Speed' }, ...[1, 0.5, 0.25, 0.1].map((s) => el('option', { value: s, textContent: `${s}× speed`, selected: s === state.speed })));
  speed.onchange = () => { state.speed = +speed.value; };
  paint();
  return { play, pos, speed, paint };
}

// ---------------------------------------------------------------- characters
/** Weapons not in use in the fighters' stance: Fio's, the split staff and the one in the left hand, drawn swords, the fan in the mouth. */
const SPARE = /^W_|boB_[RL]$|bi_boL$|lk_armsL$|swoad[RL]\d?$|ougm$/;
/** The staff in the hand, which the free one replaces in the motions that move it. */
const HELD = /bi_boR$|lk_armsR$/;

async function character(c) {
  clear();
  grid.visible = true;
  const panel = $('panel');
  panel.replaceChildren(el('h2', { textContent: c.name }), link(c.file));
  const g = await load(c.file);
  if (!g) return;
  const model = g.scene, mixer = mixers[0];
  model.traverse((o) => { if (/Pelvis$/.test(o.name)) follow ??= o; });
  model.updateWorldMatrix(true, true);
  (follow ?? model).getWorldPosition(last);
  look([last.x + 1.6, 1.4, last.z + 3.6], [last.x, 0.95, last.z]);
  const parts = new Map();
  let alt = null, clip = null;

  // ---- colours
  const own = new Map();
  each(model, (o, m) => own.set(m, m.map));
  const off = new Set((c.alt?.off ?? []).map(THREE.PropertyBinding.sanitizeNodeName));
  let turn = 0;
  async function paintAs(colour) {
    const mine = loading, now = ++turn;
    if (colour.alt && c.alt && !alt) {
      const a = await load(c.alt.file);
      if (!a) return;
      alt = a.scene;
      each(alt, (o, m) => own.set(m, m.map));
      if (clip) mixers[1].clipAction(clip).play().time = action?.time ?? 0;
    }
    const has = new Set(colour.pictures), first = colour === c.colours[0];
    const maps = new Map(await Promise.all([...new Set([...own.keys()].map((m) => m.name))].filter((n) => !first && has.has(n)).map(async (n) => {
      const t = await pictures.loadAsync(`${colour.folder}/${n}.png`);
      Object.assign(t, { flipY: false, colorSpace: THREE.SRGBColorSpace, wrapS: THREE.RepeatWrapping, wrapT: THREE.RepeatWrapping, anisotropy: 8 });
      return [n, t];
    })));
    if (mine !== loading || now !== turn) { maps.forEach((t) => t.dispose()); return; }
    for (const [m, map] of own) m.map = maps.get(m.name) ?? map;
    extra.forEach((t) => t.dispose());
    extra = [...maps.values()];
    if (alt) alt.visible = colour.alt;
    model.traverse((o) => { if (off.has(o.name)) o.visible = !(colour.alt && c.alt); });
  }
  const swatches = el('div', { className: 'swatches' }, ...c.colours.map((colour, i) => {
    const b = el('button', { textContent: 'ABCDEFGH'[i], title: colour.alt ? 'With the second set of accessories' : '' });
    b.ariaPressed = String(!i);
    b.onclick = () => {
      for (const s of swatches.children) s.ariaPressed = String(s === b);
      paintAs(colour).catch((e) => note(`The colour did not load: ${e.message ?? 'a picture is missing'}`));
    };
    return b;
  }));
  panel.append(el('h3', { textContent: 'Colours' }), swatches);

  // ---- motions
  const seek = (t) => { if (action) { mixers.forEach((m) => m.setTime(t * action.getClip().duration)); } };
  const bar = transport(seek);
  const list = el('div', { id: 'clips' });
  const unmark = () => list.querySelector('[aria-current]')?.removeAttribute('aria-current');
  const rest = button('Rest pose', () => { mixers.forEach((m) => m.stopAllAction()); action = clip = null; unmark(); });
  const find = el('input', { type: 'search', placeholder: 'Motion number', ariaLabel: 'Find a motion' });
  const byName = new Map(g.animations.map((a) => [a.name, a]));
  for (const [name, frames] of c.clips) {
    const b = el('button', { className: 'row' }, name, el('span', { textContent: `${frames} f` }));
    b.onclick = () => {
      clip = byName.get(name);
      mixers.forEach((m) => { m.stopAllAction(); m.setTime(0); m.clipAction(clip).reset().play(); });
      action = mixer.existingAction(clip);
      unmark();
      b.setAttribute('aria-current', 'true');
      state.playing = true;
      bar.paint();
      const free = clip.tracks.some((t) => t.name.startsWith('staff_'));
      for (const [n, show] of parts) {
        if (n.startsWith('staff_')) show(free);
        if (HELD.test(n)) show(!free);
      }
      mixer.update(0);
      if (!follow) return;
      follow.getWorldPosition(at);
      camera.position.x += at.x - orbit.target.x; camera.position.z += at.z - orbit.target.z;
      orbit.target.x = at.x; orbit.target.z = at.z;
      last.copy(at);
    };
    list.append(b);
  }
  find.oninput = () => { for (const b of list.children) b.hidden = !b.textContent.includes(find.value.trim()); };
  panel.append(el('h3', { textContent: `Motions (${c.clips.length})` }), find, list, el('div', { className: 'bar' }, bar.play, rest, bar.speed), bar.pos,
    check('Camera follows the fighter', state.follow, (v) => { state.follow = v; }));

  // ---- parts: a fighter has all states of a weapon at once, of which the game shows one
  const things = new Set();
  each(model, (o) => things.add(o.parent.isGroup && /Shape/.test(o.parent.name) ? o.parent : o));
  const boxes = [...things].map((o) => {
    const name = o.name.replace(/Shape.*/, '');
    o.visible = !SPARE.test(name);
    const box = check(name, o.visible, (v) => { o.visible = v; });
    parts.set(name, (v) => { o.visible = box.firstChild.checked = v; });
    return box;
  });
  panel.append(el('details', {}, el('summary', { textContent: `Parts (${boxes.length})` }), ...boxes));

  // ---- hands and faces
  const morphs = new Map();
  each(model, (o) => {
    for (const [n, i] of Object.entries(o.morphTargetDictionary ?? {})) {
      const key = `${o.userData.name ?? o.name} ${n}`;
      if (!morphs.has(key)) morphs.set(key, []);
      morphs.get(key).push([o, i]);
    }
  });
  if (morphs.size) {
    const all = el('details', {}, el('summary', { textContent: `Hand and face shapes (${morphs.size})` }));
    for (const [n, targets] of morphs) {
      const s = el('input', { type: 'range', min: 0, max: 1, step: 0.01, value: 0, ariaLabel: n });
      s.oninput = () => targets.forEach(([o, i]) => { o.morphTargetInfluences[i] = +s.value; });
      all.append(el('div', { textContent: n }), s);
    }
    panel.append(all);
  }
  (list.children[c.clips.findIndex(([n]) => n === 'motion_000')] ?? list.children[0])?.click();
}

// ---------------------------------------------------------------- arenas and effects
function playAll(g) {
  g.animations.forEach((a) => mixers[0].clipAction(a).play());
}

async function arena(a) {
  clear();
  grid.visible = false;
  $('panel').replaceChildren(el('h2', { textContent: a.name }), link(a.file));
  look([0, 1.7, 6], [0, 1.1, 0]);
  const g = await load(a.file);
  if (!g) return;
  playAll(g);
  state.playing = true;
  const things = [];
  g.scene.traverse((o) => { if (/^model_\d+$/.test(o.name)) things.push(o); });
  const { play, speed } = transport();
  $('panel').append(el('div', { className: 'bar' }, button('Fighters’ view', () => look([0, 1.7, 6], [0, 1.1, 0])), button('Whole arena', () => frame(g.scene))),
    el('div', { className: 'bar' }, play, speed), el('h3', { textContent: 'Shown' }),
    check('Arena', true, (v) => { g.scene.getObjectByName('world').visible = v; }),
    ...things.map((o) => check(o.name.replace('_', ' '), true, (v) => { o.visible = v; })));
}

/** An effect's models all stand at the origin: lays them out in rows. */
async function effect(a) {
  clear();
  grid.visible = true;
  $('panel').replaceChildren(el('h2', { textContent: a.name }), link(a.file), el('p', { textContent: `${a.models} models. The game puts them together while it runs; here they stand side by side.` }));
  const g = await load(a.file);
  if (!g) return;
  playAll(g);
  state.playing = true;
  scene.background.set('#2b333b');
  g.scene.updateWorldMatrix(true, true);
  const nodes = [];
  g.scene.traverse((o) => { if (/^model_\d+$/.test(o.name)) nodes.push(o); });
  const box = new THREE.Box3(), size = new THREE.Vector3(), mid = new THREE.Vector3();
  const wide = 4 * Math.ceil(Math.sqrt(nodes.length));
  let x = 0, z = 0, deep = 0, far = 0;
  for (const n of nodes) {
    // nothing is shown larger than 3 m or smaller than half a metre
    const big = Math.max(...box.setFromObject(n).getSize(size), 1e-3), k = Math.min(3 / big, Math.max(1, 0.5 / big));
    n.scale.setScalar(k); n.updateWorldMatrix(true, true);
    box.setFromObject(n).getSize(size); box.getCenter(mid);
    if (x + size.x > wide && x > 0) { x = 0; z -= deep + 0.5; deep = 0; }
    n.position.x += (x + size.x / 2 - mid.x) * 100; n.position.y -= box.min.y * 100; n.position.z += (z - size.z / 2 - mid.z) * 100;
    x += size.x + 0.5; deep = Math.max(deep, size.z); far = Math.max(far, x);
    $('panel').append(check(n.name.replace('_', ' '), true, (v) => { n.visible = v; }));
  }
  frame(g.scene);
}

// ---------------------------------------------------------------- sound, movies, pictures
function flat(title, ...kids) { clear(); note(); $('flat').replaceChildren(el('h2', { textContent: title }), ...kids); }

const sound = (file, more = {}) => el('audio', { controls: true, preload: 'none', src: file, ...more });

function music(m) {
  const a = sound(m.file, { autoplay: true }), kids = [a];
  if (m.loop) {
    let on = true;
    a.ontimeupdate = () => { if (on && a.currentTime >= m.loop[1] - 0.05) a.currentTime = m.loop[0]; };
    a.onended = () => { if (on) { a.currentTime = m.loop[0]; a.play(); } };
    const c = check(`Repeat from ${time(m.loop[0])}, as in the game`, true, (v) => { on = v; });
    c.style.color = '#fff';
    kids.push(c);
  }
  flat(m.name, ...kids);
}

const line = (name, f) => el('li', {}, el('span', { textContent: name }), sound(f.file), `${f.seconds.toFixed(1)} s`);
const sounds = (s) => flat(`${s.kind}: ${s.name}`, el('ul', { className: 'sounds' }, ...s.files.map((f, i) => line(String(i + 1).padStart(2, '0'), f))));

function voices(v) {
  const names = { J: 'Japanese', U: 'English' };
  const body = el('ul', { className: 'sounds' });
  const paint = () => {
    for (const b of tabs.children) b.ariaPressed = String(b.dataset.l === state.language);
    body.replaceChildren(...v.lines.filter(([, l]) => l[state.language]).map(([n, l]) => line(n, l[state.language])));
  };
  const tabs = el('div', { className: 'bar' }, ...Object.entries(names).map(([l, n]) => {
    const b = button(n, () => { state.language = l; paint(); });
    b.dataset.l = l;
    return b;
  }));
  flat(v.name, tabs, body);
  paint();
}

const movie = (m) => flat(m.name, el('video', { controls: true, autoplay: true, src: m.file }));

/** Plays the cells of a sheet one after the other. */
function flipbook(sheet, rects, pixels) {
  const c = el('canvas', { title: `${rects.length} cells` });
  const g = c.getContext('2d'), img = new Image();
  img.onload = () => {
    let px = pixels ? rects : rects.map(([x, y, w, h]) => [x * img.width, y * img.height, w * img.width, h * img.height].map(Math.round));
    px = px.filter(([x, y, w, h]) => w > 0 && h > 0 && x + w <= img.width + 1 && y + h <= img.height + 1);
    if (!px.length) { c.remove(); return; }
    c.width = Math.max(1, ...px.map((p) => p[2])); c.height = Math.max(1, ...px.map((p) => p[3]));
    let i = 0;
    const step = () => {
      const [x, y, w, h] = px[i++ % px.length];
      g.clearRect(0, 0, c.width, c.height);
      if (w > 0 && h > 0) g.drawImage(img, x, y, w, h, 0, 0, w, h);
      if (c.isConnected && px.length > 1) setTimeout(step, 80);
    };
    step();
  };
  img.src = sheet.file;
  return c;
}

function sheets(t) {
  const books = (t.sprites ?? []).map((s) => [t.files.find((f) => f.name === s.picture), s.rects, s.pixels]).filter(([f, r]) => f && r.length > 1);
  flat(`${t.name}: ${t.files.length} pictures`,
    ...(books.length ? [el('div', { className: 'sprites' }, ...books.map((b) => flipbook(...b)))] : []),
    el('div', { className: 'pics' }, ...t.files.map((f) =>
      el('a', { href: f.file, target: '_blank' }, el('img', { src: f.file, loading: 'lazy', alt: '' }), `${f.name} ${f.width} × ${f.height}`))));
}

// ---------------------------------------------------------------- lists
const OPEN = { characters: character, arenas: arena, music, sounds, voices, movies: movie, pictures: sheets, vfx: (v) => (v.file ? effect : sheets)(v) };
const SIDE = {
  characters: (c) => `${c.clips.length} motions`, arenas: (a) => `${a.models} models`, music: (m) => time(m.seconds), sounds: (s) => s.files.length,
  voices: (v) => v.lines.length, pictures: (t) => t.files.length, movies: () => '', vfx: (v) => (v.file ? `${v.models} models` : v.files.length),
};
let kind = null;

function open(k, i) {
  if (!M[k]?.length) k = Object.keys(KINDS).find((q) => M[q]?.length);
  if (!k) { note('Nothing is converted yet. Run: kofmi2_convert convert <disc> <folder>'); return; }
  i = Math.min(Math.max(i | 0, 0), M[k].length - 1);
  history.replaceState(null, '', `#${k}/${i}`);
  if (k !== kind) lists(k);
  $('list').querySelector('[aria-current]')?.removeAttribute('aria-current');
  const b = $('list').querySelector(`[data-i="${i}"]`);
  b?.setAttribute('aria-current', 'true');
  b?.scrollIntoView({ block: 'nearest' });
  const solid = M[k][i].file?.endsWith('.glb');
  document.body.classList.toggle('wide', !solid);
  if (solid) $('flat').replaceChildren();
  OPEN[k](M[k][i]);
}

function lists(k) {
  kind = k;
  for (const b of $('kinds').children) b.toggleAttribute('aria-current', b.dataset.k === k);
  $('find').value = '';
  const out = [];
  let group = null;
  M[k].forEach((r, i) => {
    if (r.kind && r.kind !== group) { group = r.kind; out.push(el('h2', { textContent: group })); }
    const b = el('button', { className: 'row', onclick: () => open(k, i) }, r.name, el('span', { textContent: SIDE[k](r) }));
    b.dataset.i = i;
    b.dataset.text = `${r.name} ${r.kind ?? ''}`.toLowerCase();
    out.push(b);
  });
  $('list').replaceChildren(...out);
}

$('find').oninput = () => {
  const q = $('find').value.trim().toLowerCase();
  for (const b of $('list').querySelectorAll('[data-i]')) b.hidden = !b.dataset.text.includes(q);
};
for (const [k, name] of Object.entries(KINDS)) {
  if (!M[k]?.length) continue;
  const b = el('button', { textContent: name, onclick: () => open(k, 0) });
  b.dataset.k = k;
  $('kinds').append(b);
}
const go = () => { const [k, i] = location.hash.slice(1).split('/'); open(k || 'characters', +i); };
addEventListener('hashchange', go);
resize();
go();
