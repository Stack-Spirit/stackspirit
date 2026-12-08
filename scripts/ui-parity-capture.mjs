#!/usr/bin/env node
// Capture the DeepSeek Harness web reference (light + dark) and the StackSpirit mock web build
// with headless Chromium at 1280x800. Never prints the tokenised URL.
//
// Usage: node scripts/ui-parity-capture.mjs ref   # needs `ui-parity-reference.sh serve` running
//        node scripts/ui-parity-capture.mjs ss    # needs a mock build: see docs/UI-PARITY-AUDIT.md
// Env: DSH_WORK (default /tmp/dsh-ref), PLAYWRIGHT_CORE (path to playwright-core index.mjs),
//      CHROME_BIN (chrome-headless-shell or chrome), SS_MOCK_DIST (default /tmp/ss-mock-dist),
//      OUT (default docs/ui-parity/reference).
import fs from 'node:fs';
import path from 'node:path';
import http from 'node:http';
import crypto from 'node:crypto';

const WORK = process.env.DSH_WORK ?? '/tmp/dsh-ref';
const OUT = process.env.OUT ?? 'docs/ui-parity/reference';
const PW = process.env.PLAYWRIGHT_CORE ??
  fs.readdirSync(`${WORK}/node_modules/.pnpm`).filter((d) => d.startsWith('playwright-core@')).sort()
    .map((d) => `${WORK}/node_modules/.pnpm/${d}/node_modules/playwright-core/index.mjs`)[0];
const { chromium } = await import(PW);
const launch = { args: ['--disable-gpu'], executablePath: process.env.CHROME_BIN };
const sha = (f) => crypto.createHash('sha256').update(fs.readFileSync(f)).digest('hex');
fs.mkdirSync(OUT, { recursive: true });

async function ref() {
  const url = fs.readFileSync(`${WORK}/url.txt`, 'utf8').trim();
  const home = `${WORK}/home`;
  fs.mkdirSync(`${home}/demo-workspace`, { recursive: true });
  const b = await chromium.launch(launch);
  const shot = async (scheme, file) => {
    const ctx = await b.newContext({ viewport: { width: 1280, height: 800 }, colorScheme: scheme });
    const p = await ctx.newPage();
    await p.goto(url);
    await p.waitForTimeout(3000);
    await p.getByRole('button', { name: 'Continue' }).click({ timeout: 3000 }).catch(() => {}); // Preview Notice
    if (!(await p.getByText('demo-workspace').count())) {
      // Sign-in "Get started" card opens on first workspace click; close it, then choose again.
      await p.getByText('Choose workspace').first().click({ timeout: 5000 }).catch(() => {});
      await p.waitForTimeout(800);
      await p.getByRole('presentation').getByRole('button').first().click({ timeout: 2000 }).catch(() => {});
      await p.getByText('Choose workspace').first().click({ timeout: 5000 });
      await p.waitForTimeout(800);
      await p.getByText('demo-workspace').first().click();
      await p.getByRole('button', { name: 'Open' }).click();
      await p.waitForTimeout(1500);
    }
    // The "Get started" sign-in card (no provider configured) may be re-shown on load: close it.
    for (let i = 0; i < 3 && (await p.getByText('Get started', { exact: true }).count()); i++) {
      await p.keyboard.press('Escape');
      await p.waitForTimeout(600);
    }
    await p.waitForTimeout(500);
    const theme = await p.evaluate(() => ({ scheme: getComputedStyle(document.documentElement).colorScheme,
      bg: getComputedStyle(document.body).backgroundColor }));
    await p.screenshot({ path: path.join(OUT, file) });
    console.log(file, JSON.stringify(theme));
    await ctx.close();
  };
  await shot('light', 'dsh-light-home.png');
  await shot('dark', 'dsh-dark-home.png');
  await b.close();
  const l = path.join(OUT, 'dsh-light-home.png'), d = path.join(OUT, 'dsh-dark-home.png');
  if (sha(l) === sha(d)) { fs.rmSync(d); console.log('dark identical to light: removed dsh-dark-home.png -> dark is N/A'); }
  else console.log('dark differs from light: dsh-dark-home.png kept');
}

async function ss() {
  const dist = process.env.SS_MOCK_DIST ?? '/tmp/ss-mock-dist';
  const types = { '.html': 'text/html', '.js': 'text/javascript', '.css': 'text/css', '.png': 'image/png', '.svg': 'image/svg+xml' };
  const srv = http.createServer((q, r) => {
    let f = path.join(dist, decodeURIComponent(q.url.split('?')[0]));
    if (!fs.existsSync(f) || fs.statSync(f).isDirectory()) f = path.join(dist, 'index.html');
    r.writeHead(200, { 'content-type': types[path.extname(f)] ?? 'application/octet-stream' });
    fs.createReadStream(f).pipe(r);
  }).listen(0, '127.0.0.1');
  await new Promise((r) => srv.once('listening', r));
  const b = await chromium.launch(launch);
  const base = `http://127.0.0.1:${srv.address().port}/`;
  const page = async (scheme, scenario) => {
    const p = await (await b.newContext({ viewport: { width: 1280, height: 800 }, colorScheme: scheme })).newPage();
    await p.goto(scenario ? `${base}?scenario=${scenario}` : base);
    await p.waitForTimeout(2500);
    return p;
  };
  const connect = async (p) => {
    await p.getByTestId('connect-prompt-connect').click({ timeout: 3000 }).catch(() => {});
    await p.waitForTimeout(1500);
  };
  for (const scheme of ['light', 'dark']) {
    const home = await page(scheme);
    await home.screenshot({ path: path.join(OUT, `ss-mock-${scheme}-home.png`) });
    console.log(`ss-mock-${scheme}-home.png`);
    // Chat: one user message (right-aligned bubble) and one assistant reply, header on one row.
    const chat = await page(scheme, 'chat-tools');
    await connect(chat);
    await chat.getByRole('button', { name: /Set up with AI/ }).click({ timeout: 3000 }).catch(() => {});
    await chat.getByRole('textbox', { name: 'Message' }).fill('Set up my server');
    await chat.keyboard.press('Enter');
    await chat.getByTestId('assistant-message').first().waitFor({ timeout: 15000 });
    await chat.waitForTimeout(2500);
    await chat.screenshot({ path: path.join(OUT, `ss-mock-${scheme}-chat.png`) });
    console.log(`ss-mock-${scheme}-chat.png`);
    // Header, read-only state: another app owns the session, so the ownership line sits under the bar.
    const ro = await page(scheme, 'owner-idle');
    await connect(ro);
    await ro.getByTestId('ownership-banner').waitFor({ timeout: 8000 });
    await ro.screenshot({ path: path.join(OUT, `ss-mock-${scheme}-chat-header-readonly.png`), clip: { x: 280, y: 0, width: 1000, height: 90 } });
    console.log(`ss-mock-${scheme}-chat-header-readonly.png`);
    // Header, held state: only when the mock build can hold a writer lease (the preview never does).
    const held = await page(scheme, 'owner-idle');
    await connect(held);
    const take = held.getByTestId('writer-take-over');
    if (await take.count()) {
      await take.click();
      await held.getByRole('button', { name: 'Take over', exact: true }).last().click();
      await held.getByTestId('writer-release').waitFor({ timeout: 8000 }).catch(() => {});
      if (await held.getByTestId('writer-release').count()) {
        await held.screenshot({ path: path.join(OUT, `ss-mock-${scheme}-chat-header-held.png`), clip: { x: 280, y: 0, width: 1000, height: 90 } });
        console.log(`ss-mock-${scheme}-chat-header-held.png`);
      } else console.log(`held state not reachable in the mock (${scheme})`);
    } else console.log(`held/Take over not offered by the preview mock (${scheme}): covered by component tests`);
  }
  await b.close(); srv.close();
  const l = path.join(OUT, 'ss-mock-light-home.png'), d = path.join(OUT, 'ss-mock-dark-home.png');
  if (sha(l) === sha(d)) { fs.rmSync(d); console.log('StackSpirit dark identical to light: removed (N/A)'); }
}

// StackSpirit web (mock) build at desktop window sizes, into docs/ui-parity/reference/desktop/.
// The native Tauri window cannot be driven here (no input injection, no host), so this is the same
// UI bundle (VITE_SPIRIT_MOCK=1) in headless Chromium; say so wherever the PNGs are cited.
async function ssDesktop() {
  const dist = process.env.SS_MOCK_DIST ?? '/tmp/ss-mock-dist';
  const out = path.join(OUT, 'desktop');
  fs.mkdirSync(out, { recursive: true });
  const types = { '.html': 'text/html', '.js': 'text/javascript', '.css': 'text/css', '.png': 'image/png', '.svg': 'image/svg+xml' };
  const srv = http.createServer((q, r) => {
    let f = path.join(dist, decodeURIComponent(q.url.split('?')[0]));
    if (!fs.existsSync(f) || fs.statSync(f).isDirectory()) f = path.join(dist, 'index.html');
    r.writeHead(200, { 'content-type': types[path.extname(f)] ?? 'application/octet-stream' });
    fs.createReadStream(f).pipe(r);
  }).listen(0, '127.0.0.1');
  await new Promise((r) => srv.once('listening', r));
  const b = await chromium.launch(launch);
  const base = `http://127.0.0.1:${srv.address().port}/`;
  const open = async (scenario, w, h) => {
    const p = await (await b.newContext({ viewport: { width: w, height: h }, colorScheme: 'light' })).newPage();
    await p.goto(`${base}?scenario=${scenario}`);
    await p.waitForTimeout(2500);
    await p.getByTestId('connect-prompt-connect').click({ timeout: 3000 }).catch(() => {});
    await p.waitForTimeout(1500);
    return p;
  };
  const sizes = [[1280, 800, ''], [1600, 1000, '-1600']];
  for (const [w, h, sfx] of sizes) {
    const chat = await open('chat-tools', w, h);
    await chat.getByRole('button', { name: /Set up with AI/ }).click({ timeout: 3000 }).catch(() => {});
    await chat.getByRole('textbox', { name: 'Message' }).fill('Hello, can you summarise this repo?');
    await chat.keyboard.press('Enter');
    await chat.getByTestId('assistant-message').first().waitFor({ timeout: 15000 });
    await chat.waitForTimeout(2500);
    await chat.screenshot({ path: path.join(out, `ss-desktop-chat${sfx}.png`) });
    const geo = await chat.getByTestId('user-message').evaluate((e) => {
      const r = e.getBoundingClientRect(), c = getComputedStyle(e);
      return { x: r.x, w: r.width, h: r.height, pad: c.padding, rad: c.borderRadius, bg: c.backgroundColor };
    });
    console.log(`chat${sfx}`, JSON.stringify(geo));
    if (!sfx) {
      await chat.getByTestId('composer-model').click({ timeout: 5000 }).catch((e) => console.log('model seat:', e.message.split('\n')[0]));
      await chat.waitForTimeout(800);
      await chat.screenshot({ path: path.join(out, 'ss-desktop-composer.png') });
    }
    const ro = await open('owner-idle', w, h);
    await ro.getByTestId('ownership-banner').waitFor({ timeout: 8000 });
    await ro.screenshot({ path: path.join(out, `ss-desktop-header-readonly${sfx}.png`), clip: { x: 0, y: 0, width: w, height: 110 } });
    const held = await open('owner-idle', w, h);
    const take = held.getByTestId('writer-take-over');
    if (await take.count()) {
      await take.click();
      await held.getByRole('button', { name: 'Take over', exact: true }).last().click();
      await held.getByTestId('writer-release').waitFor({ timeout: 8000 }).catch(() => {});
      if (await held.getByTestId('writer-release').count())
        await held.screenshot({ path: path.join(out, `ss-desktop-header-held${sfx}.png`), clip: { x: 0, y: 0, width: w, height: 110 } });
      else console.log('held not reachable in mock');
    } else console.log('Take over not offered in mock');
  }
  const set = await open('chat-tools', 1280, 800);
  await set.getByRole('button', { name: /Settings/ }).first().click({ timeout: 5000 });
  await set.getByRole('menuitem', { name: 'Settings' }).click({ timeout: 5000 }).catch((e) => console.log('settings item:', e.message.split('\n')[0]));
  await set.waitForTimeout(1000);
  await set.getByText(/Harnesses/).first().click({ timeout: 3000 }).catch(() => {});
  await set.waitForTimeout(1000);
  console.log((await set.innerText('body')).slice(0, 400).replace(/\n+/g, ' | '));
  await set.screenshot({ path: path.join(out, 'ss-desktop-settings.png') });
  await b.close(); srv.close();
}

// Held-state header. The shipped mock never holds a writer lease, so build a throwaway preview
// bundle (outside the repo, in a tmp dir) that decorates MockBridge chat views with the same held
// wire shape chatTakeover.test.tsx uses, then screenshot the header. Same UI code, no repo changes.
async function ssHeld() {
  const { build } = await import(path.resolve('node_modules/vite/dist/node/index.js'));
  const react = (await import(path.resolve('node_modules/@vitejs/plugin-react/dist/index.js'))).default;
  const repo = process.cwd();
  const tmp = fs.mkdtempSync('/tmp/ss-held-');
  fs.symlinkSync(path.join(repo, 'node_modules'), path.join(tmp, 'node_modules'));
  const ui = path.join(repo, 'packages/spirit-ui/src');
  fs.writeFileSync(path.join(tmp, 'index.html'), '<!doctype html><html><body><div id="root"></div><script type="module" src="./main.tsx"></script></body></html>');
  fs.writeFileSync(path.join(tmp, 'main.tsx'), `
import { createRoot } from "react-dom/client";
import { MockBridge } from "${ui}/bridge/MockBridge";
import { NextShell } from "${ui}/next/NextShell";
import "${ui}/styles.css";
const bridge: any = new MockBridge("busy");
const hold = (v: any) => ({ ...v, state: "ready", attached: true, access: "owner",
  ownership: { kind: "desktop_ui", label: "StackSpirit · macbook", holder: "stackspirit", node: "macbook", mode: "interactive", state: "active", activity: "idle" },
  writer: { state: "held", can_take_over: false, can_release: true } });
for (const k of ["start", "attach"]) { const f = bridge.chat[k].bind(bridge.chat); bridge.chat[k] = async (x: any) => hold(await f(x)); }
createRoot(document.getElementById("root")!).render(<NextShell bridge={bridge} />);
`);
  const out = path.join(tmp, 'dist');
  await build({ root: tmp, configFile: false, logLevel: 'error', plugins: [react()], build: { outDir: out, emptyOutDir: true },
    resolve: { alias: { '@stackspirit/ui': path.join(ui, 'index.ts') } }, server: { fs: { strict: false } } });
  const types = { '.html': 'text/html', '.js': 'text/javascript', '.css': 'text/css' };
  const srv = http.createServer((q, r) => {
    let f = path.join(out, decodeURIComponent(q.url.split('?')[0]));
    if (!fs.existsSync(f) || fs.statSync(f).isDirectory()) f = path.join(out, 'index.html');
    r.writeHead(200, { 'content-type': types[path.extname(f)] ?? 'application/octet-stream' });
    fs.createReadStream(f).pipe(r);
  }).listen(0, '127.0.0.1');
  await new Promise((r) => srv.once('listening', r));
  const b = await chromium.launch(launch);
  const dir = path.join(OUT, 'desktop');
  for (const [w, h, sfx] of [[1280, 800, ''], [1600, 1000, '-1600']]) {
    const p = await (await b.newContext({ viewport: { width: w, height: h }, colorScheme: 'light' })).newPage();
    await p.goto(`http://127.0.0.1:${srv.address().port}/`);
    await p.waitForTimeout(2000);
    await p.getByTestId('connect-prompt-connect').click({ timeout: 3000 }).catch(() => {});
    await p.getByTestId('writer-release').waitFor({ timeout: 10000 });
    await p.screenshot({ path: path.join(dir, `ss-desktop-header-held${sfx}.png`), clip: { x: 0, y: 0, width: w, height: 110 } });
    console.log(`ss-desktop-header-held${sfx}.png`);
  }
  await b.close(); srv.close(); fs.rmSync(tmp, { recursive: true, force: true });
}

const mode = process.argv[2];
if (mode === 'ref') await ref(); else if (mode === 'ss') await ss();
else if (mode === 'ss-desktop') await ssDesktop();
else if (mode === 'ss-held') await ssHeld();
else { console.error('usage: ui-parity-capture.mjs ref|ss|ss-desktop|ss-held'); process.exit(2); }
