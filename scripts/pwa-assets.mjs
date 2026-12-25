#!/usr/bin/env node
// Make a Rune web build installable as the Nexus phone PWA (plans/64 step 8b, plans/63).
//
//   node scripts/pwa-assets.mjs [dist-pwa]
//
// Run after Rune's web-build.sh (which writes index.html). Adds the manifest, service worker, PWA icons and the
// iOS standalone meta tags, reusing NSH's PWA assets. The service worker never intercepts /api/* (the event
// stream) and serves a precached, build-versioned Rune shell cache-first.
import fs from "node:fs";
import path from "node:path";
import crypto from "node:crypto";
import zlib from "node:zlib";
import { promisify } from "node:util";
import { fileURLToPath } from "node:url";

const root = path.join(path.dirname(fileURLToPath(import.meta.url)), "..");
const out = process.argv[2] ?? "dist-pwa";
const appDir = path.resolve(root, out);
const iconsDir = path.join(appDir, "icons");
// Brand icons come from the nexus-interface component. NEXUS_BRAND_DIR overrides; otherwise the first of the
// Nexus Prime layout (../interface/brand) or a sibling checkout (../nexus-interface/brand) that exists.
const brand = [process.env.NEXUS_BRAND_DIR, path.join(root, "..", "interface", "brand"), path.join(root, "..", "nexus-interface", "brand")]
  .filter(Boolean)
  .find((d) => fs.existsSync(path.join(d, "nexus-192.png")));
if (!brand) {
  console.error("pwa-assets: brand icons not found; set NEXUS_BRAND_DIR to nexus-interface's brand/ directory");
  process.exit(1);
}
// The two PWA background colours (NSH's generated theme). NEXUS_NSH_THEME may point at a generated
// nexus-nsh/gen/theme.json; the default is the vendored copy of those values.
const theme = process.env.NEXUS_NSH_THEME
  ? JSON.parse(fs.readFileSync(process.env.NEXUS_NSH_THEME, "utf8")).cssVars
  : { dark: { background: "#0B0B0B" }, light: { background: "#FCFCFC" } };
const dark = theme.dark.background;
const light = theme.light.background;

if (!fs.existsSync(path.join(appDir, "index.html"))) {
  console.error(`pwa-assets: ${appDir}/index.html is missing (run the Rune web build first)`);
  process.exit(1);
}

fs.mkdirSync(iconsDir, { recursive: true });
for (const [from, to] of [["nexus-192.png", "pwa-192.png"], ["nexus-512.png", "pwa-512.png"], ["nexus-180.png", "pwa-180.png"]]) {
  fs.copyFileSync(path.join(brand, from), path.join(iconsDir, to));
}

// Each build has one version: the hash of everything it serves and of this script. Page, program, JS and fonts
// live in one cache named after it, and every file is checked against its hash, so versions never mix.
function shellFiles(dir, base = "") {
  const files = [];
  for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
    if (entry.name.startsWith(".") || /^sw\.js(\.(br|gz))?$|\.(br|gz)$/.test(entry.name)) continue;
    const rel = base ? `${base}/${entry.name}` : entry.name;
    if (entry.isDirectory()) files.push(...shellFiles(path.join(dir, entry.name), rel));
    else if (entry.name !== "app.d.ts" && entry.name !== "app_bg.wasm.d.ts") files.push(rel);
  }
  return files.sort();
}
const template = fs.readFileSync(path.join(appDir, "index.html"), "utf8");
if (template.includes("data-nexus-boot")) {
  console.error("pwa-assets: index.html was already processed (run the Rune web build again first)");
  process.exit(1);
}

const manifest = {
  id: "./",
  name: "Nexus",
  short_name: "Nexus",
  description: "Nexus on your phone.",
  start_url: "./",
  scope: "./",
  display: "standalone",
  background_color: dark,
  theme_color: dark,
  icons: [
    { src: "icons/pwa-192.png", sizes: "192x192", type: "image/png", purpose: "any" },
    { src: "icons/pwa-512.png", sizes: "512x512", type: "image/png", purpose: "any" },
    { src: "icons/pwa-512.png", sizes: "512x512", type: "image/png", purpose: "maskable" },
  ],
};
fs.writeFileSync(path.join(appDir, "manifest.webmanifest"), JSON.stringify(manifest, null, 2) + "\n");

const hashOf = (bytes) => crypto.createHash("sha256").update(bytes).digest("hex").slice(0, 16);
const files = shellFiles(appDir).filter((rel) => rel !== "index.html");
const version = crypto.createHash("sha256").update(template).update(fs.readFileSync(fileURLToPath(import.meta.url)));
for (const rel of files) version.update(rel).update(fs.readFileSync(path.join(appDir, rel)));
const shellVersion = version.digest("hex").slice(0, 12);

// Brotli 11 (and gzip) files beside the originals: the host serves them as they are.
const brotli = promisify(zlib.brotliCompress);
const gzip = promisify(zlib.gzip);
const COMPRESSIBLE = /\.(html|js|wasm|json|webmanifest|svg|otf|ttf|css)$/;
async function compress(rel) {
  const file = path.join(appDir, rel);
  const bytes = fs.readFileSync(file);
  fs.rmSync(`${file}.br`, { force: true });
  fs.rmSync(`${file}.gz`, { force: true });
  if (!COMPRESSIBLE.test(rel) || bytes.length < 1024) return bytes.length;
  const br = await brotli(bytes, { params: { [zlib.constants.BROTLI_PARAM_QUALITY]: 11, [zlib.constants.BROTLI_PARAM_SIZE_HINT]: bytes.length } });
  fs.writeFileSync(`${file}.br`, br);
  fs.writeFileSync(`${file}.gz`, await gzip(bytes, { level: 9 }));
  return br.length;
}
const sent = Object.fromEntries(await Promise.all(files.map(async (rel) => [rel, await compress(rel)])));

// Fonts and separately loaded highlighters are not needed for the first frame: a first visit does not wait for them.
const late = (rel) => /\.(ttf|otf)$|^(mermaid|highlights|spell)[^/]*\.wasm$/.test(rel);
const entry = (rel) => [rel, fs.statSync(path.join(appDir, rel)).size, sent[rel], hashOf(fs.readFileSync(path.join(appDir, rel)))];
// What the page itself downloads before it starts the app.
const core = files.filter((rel) => rel === "app.js" || rel.startsWith("snippets/") || rel === "app_bg.wasm").map(entry);

// The loading screen and start-up. Stringified into the page, so it uses nothing from this script.
async function boot(B) {
  const CACHE = "nexus-app-" + B.v;
  const $ = (id) => document.getElementById(id);
  const screen = $("status"), text = $("status-text"), bar = $("status-bar"), fill = bar.firstElementChild, retry = $("status-retry");
  const sw = "serviceWorker" in navigator ? navigator.serviceWorker : null;
  let abort, watchdog, imported = false, started = false, updating = false, last = "";
  const mb = (n) => (n / 1e6).toFixed(1);
  const say = (words, part) => {
    text.textContent = last = words;
    bar.style.visibility = part == null ? "hidden" : "visible";
    if (part != null) { fill.style.width = Math.round(part * 100) + "%"; bar.setAttribute("aria-valuenow", Math.round(part * 100)); }
  };
  const alive = () => {
    clearTimeout(watchdog);
    if (!retry.hidden) { retry.hidden = true; text.textContent = last; }
    watchdog = setTimeout(() => { text.textContent = "Nothing has arrived for 20 seconds. Check the connection to your computer."; retry.hidden = false; }, 20000);
  };
  const fail = (words) => { clearTimeout(watchdog); say(words); retry.hidden = false; };
  const within = (ms, promise) => Promise.race([promise, new Promise((done) => setTimeout(done, ms))]);
  const changed = () => new Promise((done) => sw.addEventListener("controllerchange", () => done(true), { once: true }));
  // Makes a downloaded build the one in use; false when another open window still needs the old one.
  const activate = async (worker, force) => {
    const taken = changed();
    worker.postMessage({ type: "activate", force });
    return !!(await within(2000, taken));
  };

  async function get(file, signal, progress) {
    const response = await fetch("./" + file[0], { cache: "no-cache", signal });
    if (!response.ok) throw new Error("The computer answered " + response.status + " for " + file[0] + ".");
    const reader = response.body.getReader(), chunks = [];
    for (;;) {
      const { done, value } = await reader.read();
      if (done) break;
      chunks.push(value);
      progress(value.length);
    }
    const blob = new Blob(chunks, { type: response.headers.get("content-type") || "" });
    if (crypto.subtle) {
      const digest = new Uint8Array(await crypto.subtle.digest("SHA-256", await blob.arrayBuffer()));
      const hex = Array.from(digest.slice(0, 8), (b) => b.toString(16).padStart(2, "0")).join("");
      if (hex !== file[3]) throw new Error("Nexus was updated while it was loading.");
    }
    return blob;
  }

  async function run() {
    abort = new AbortController();
    const signal = abort.signal;
    retry.hidden = true;
    try {
      let cache = null, stored = true;
      try { cache = await caches.open(CACHE); } catch { stored = false; }
      const held = {};
      const missing = [];
      for (const file of B.files) {
        const hit = cache && (await cache.match("./" + file[0]).catch(() => null));
        if (hit) { if (file[0] === "app_bg.wasm") held.wasm = hit; }
        else missing.push(file);
      }
      if (missing.length) {
        // Progress counts decoded bytes against decoded sizes; the words count what crosses the network.
        const total = missing.reduce((n, f) => n + f[2], 0);
        let got = 0;
        const show = () => say("Downloading Nexus · " + mb(got) + " of " + mb(total) + " MB", got / total);
        show();
        alive();
        await Promise.all(missing.map(async (file) => {
          const blob = await get(file, signal, (n) => { got = Math.min(total, got + (n / file[1]) * file[2]); alive(); show(); });
          const made = () => new Response(blob, { headers: { "content-type": blob.type, "x-nexus-hash": file[3] } });
          if (file[0] === "app_bg.wasm") held.wasm = made();
          if (cache) await cache.put("./" + file[0], made()).catch(() => { stored = false; });
        }));
      }
      say("Starting…", missing.length ? 1 : null);
      alive();
      // The worker is registered only now, so it finds the files here and downloads none of them again.
      if (sw && stored) {
        await within(3000, (async () => {
          const controlled = sw.controller ? null : changed();
          await sw.register("/sw.js", { scope: "/" });
          await controlled;
        })().catch(() => {}));
      }
      imported = true;
      const app = await import("./app.js");
      await app.default({ module_or_path: held.wasm });
      clearTimeout(watchdog);
      const frame = () => within(100, new Promise((done) => requestAnimationFrame(done)));
      for (let i = 0; i < 40 && !document.querySelector("canvas"); i++) await within(50, new Promise(() => {}));
      await frame();
      await frame();
      screen.remove();
      started = true;
      if (sw) follow().catch(() => {});
    } catch (error) {
      if (signal.aborted) return;
      abort.abort();
      console.error(error);
      fail("Nexus could not be loaded. " + (error && error.message ? error.message : error));
    }
  }

  async function follow() {
    const registration = await sw.getRegistration();
    if (!registration) return;
    (sw.controller || registration.active)?.postMessage({ type: "started", v: B.v });
    const ready = () => {
      if (!registration.waiting || updating) return;
      window.__nexusUpdate = true;
      window.dispatchEvent(new Event("nexus-update"));
    };
    const watch = (worker) => worker?.addEventListener("statechange", () => { if (worker.state === "installed") ready(); });
    registration.addEventListener("updatefound", () => watch(registration.installing));
    watch(registration.installing);
    ready();
    const check = () => registration.update().catch(() => {});
    document.addEventListener("visibilitychange", () => { if (!document.hidden) check(); });
    check();
  }

  // The banner's Reload action.
  window.__nexusReload = async () => {
    const waiting = (await sw?.getRegistration())?.waiting;
    if (waiting) await activate(waiting, true);
    location.reload();
  };
  // Core is newer than this build can talk to: fetch the new build now, in view, and restart into it.
  window.__nexusUpdateNow = async () => {
    if (updating) return;
    updating = true;
    const registration = await sw?.getRegistration().catch(() => null);
    if (!registration) {
      // Without a worker the page is not cached: one reload fetches the current build.
      try { if (sessionStorage.nexusUpdated !== B.v) { sessionStorage.nexusUpdated = B.v; location.reload(); } } catch {}
      return;
    }
    const show = () => { document.body.append(screen); say("Updating Nexus…", 0); alive(); };
    const progress = (event) => {
      if (event.data?.type !== "progress" || !event.data.total) return;
      alive();
      say("Updating Nexus · " + mb(event.data.done) + " of " + mb(event.data.total) + " MB", event.data.done / event.data.total);
    };
    sw.addEventListener("message", progress);
    sw.startMessages?.();
    try {
      await registration.update();
      const worker = registration.installing || registration.waiting;
      if (!worker) { updating = false; return; }
      show();
      await new Promise((done, failed) => {
        const state = () => {
          if (worker.state === "redundant") failed(new Error("The update did not finish downloading."));
          else if (worker.state !== "installing") done();
        };
        worker.addEventListener("statechange", state);
        state();
      });
      clearTimeout(watchdog);
      say("Starting…", 1);
      await activate(worker, true);
      location.reload();
    } catch (error) {
      updating = false;
      if (screen.isConnected) fail("Nexus needs an update and could not download it. " + (error.message || error));
    }
  };

  retry.onclick = () => {
    // A failed module import is remembered by the browser, so after one only a new page can try again.
    if (imported || started) { location.reload(); return; }
    abort.abort();
    run();
  };

  // A build downloaded last time is used from this start on.
  const registration = await sw?.getRegistration().catch(() => null);
  if (registration?.waiting && registration.active && (await activate(registration.waiting, false))) { location.reload(); return; }
  await run();
}

const icon = fs.readFileSync(path.join(brand, "nexus-192.png")).toString("base64");
const loadingStyle = `<style data-nexus-boot>html,body{background:${light};color:#1a1a1a}#status{position:fixed;inset:0;z-index:10;display:flex;flex-direction:column;align-items:center;justify-content:center;gap:16px;padding:24px;box-sizing:border-box;text-align:center;font:15px/1.4 system-ui,sans-serif;background:${light}}#status img{width:72px;height:72px;border-radius:16px}#status b{font-size:20px}#status-bar{width:200px;height:3px;border-radius:2px;background:#8884;overflow:hidden}#status-bar i{display:block;height:100%;width:0;background:currentColor;transition:width .2s linear}#status-text{margin:0;max-width:280px;min-height:42px;font-variant-numeric:tabular-nums}#status-retry{font:inherit;color:inherit;background:none;border:1px solid #8888;border-radius:6px;padding:10px 20px;touch-action:manipulation}#status-retry[hidden]{display:none}@media (prefers-color-scheme:dark){html,body{background:${dark};color:#eee}#status{background:${dark}}}@media (prefers-reduced-motion:reduce){#status-bar i{transition:none}}</style>`;
const loadingScreen = `<div id="status"><img alt="" src="data:image/png;base64,${icon}"><b>Nexus</b><div id="status-bar" role="progressbar" aria-label="Loading Nexus" aria-valuemin="0" aria-valuemax="100" style="visibility:hidden"><i></i></div><p id="status-text" aria-live="polite">Starting…</p><button id="status-retry" type="button" hidden>Try again</button></div>`;
// Indentation and whole-line comments are dropped to keep the page small.
const script = boot.toString().split("\n").map((line) => line.trim()).filter((line) => line && !line.startsWith("//")).join("\n");

// Rune's page shows a bare "Loading…" and starts the app itself; both are replaced.
function swap(html, pattern, replacement) {
  if (!pattern.test(html)) {
    console.error(`pwa-assets: index.html no longer matches Rune's page template (${pattern})`);
    process.exit(1);
  }
  return html.replace(pattern, () => replacement);
}
// Only the `#status` rule goes: the rest of Rune's style (page box, focus ring) stays.
let html = swap(template, /#status\{[^}]*\}/, "");
html = swap(html, /<(div|main) id="status"[^>]*>[^<]*<\/\1>/, loadingScreen);
html = swap(html, /<script type="module">[\s\S]*?<\/script>/, `<script type="module" data-nexus-boot>\n${script}\nboot(${JSON.stringify({ v: shellVersion, files: core })});\n</script>`);
// A home-screen PWA focuses a hidden 1 px field to open the keyboard; iOS then scrolls the document to reveal it
// even with `overflow:hidden`, sliding the fixed canvas (and the conversation header) off screen. Pin the document
// to the origin and put it back after every focus/viewport settle. The app itself keeps the layout viewport and
// pads the phone shell for the keyboard (see `src/web_shell.rs`).
const shellLock = `<style data-nexus-pwa-shell>html,body{position:fixed;inset:0;width:100%;height:100%;margin:0;overflow:hidden;overscroll-behavior:none;touch-action:none}</style>
<script data-nexus-pwa-shell>(function(){var lock=function(){if(window.scrollX!==0||window.scrollY!==0)window.scrollTo(0,0);if(document.documentElement.scrollTop!==0)document.documentElement.scrollTop=0;if(document.body&&document.body.scrollTop!==0)document.body.scrollTop=0};document.addEventListener("focusin",lock,true);window.addEventListener("scroll",lock,{passive:true});window.addEventListener("resize",lock,{passive:true});if(window.visualViewport){window.visualViewport.addEventListener("scroll",lock,{passive:true});window.visualViewport.addEventListener("resize",lock,{passive:true})}window.addEventListener("pageshow",lock);lock()})()</script>`;
const head = [
  `<link rel="manifest" href="manifest.webmanifest">`,
  `<link rel="apple-touch-icon" href="icons/pwa-180.png">`,
  `<link rel="icon" href="icons/pwa-192.png">`,
  `<meta name="theme-color" content="${light}" media="(prefers-color-scheme: light)">`,
  `<meta name="theme-color" content="${dark}" media="(prefers-color-scheme: dark)">`,
  `<meta name="apple-mobile-web-app-capable" content="yes">`,
  `<meta name="mobile-web-app-capable" content="yes">`,
  `<meta name="apple-mobile-web-app-status-bar-style" content="default">`,
  `<meta name="apple-mobile-web-app-title" content="Nexus">`,
  `<script>window.__NEXUS_PWA__=true</script>`,
].join("\n");
html = html.replace(/<title>[^<]*<\/title>/, `<title>Nexus</title>\n${head}\n${shellLock}\n${loadingStyle}`);
fs.writeFileSync(path.join(appDir, "index.html"), html);
sent["index.html"] = await compress("index.html");
const shell = ["index.html", ...files].map((rel) => [...entry(rel), late(rel) ? 1 : 0]);

const sw = `// Nexus phone PWA service worker for the Rune client (plans/64 step 8b).
// /api/* is the Core event stream and every Core request: never intercepted, never cached.
// One build, one cache. A new build downloads completely beside the running one and waits; the page activates it
// at its next start. Old caches go only after the new build has started once.
const VERSION = "${shellVersion}";
const SHELL = "nexus-app-" + VERSION;
// [path, size, bytes sent, hash, late]
const FILES = ${JSON.stringify(shell)};

const olderCaches = async () => (await caches.keys()).filter((key) => key.startsWith("nexus-") && key !== SHELL);

async function keep(cache, [file, , , hash], older) {
  const key = file === "index.html" ? "./" : "./" + file;
  const same = (response) => response && response.headers.get("x-nexus-hash") === hash;
  if (same(await cache.match(key))) return;
  for (const name of older) {
    const found = await (await caches.open(name)).match(key);
    if (same(found)) return cache.put(key, found);
  }
  const response = await fetch(key, { cache: "no-cache" });
  if (!response.ok) throw new Error(key + " " + response.status);
  const bytes = await response.arrayBuffer();
  const digest = new Uint8Array(await crypto.subtle.digest("SHA-256", bytes));
  if (Array.from(digest.slice(0, 8), (b) => b.toString(16).padStart(2, "0")).join("") !== hash) throw new Error(key + " changed");
  await cache.put(key, new Response(bytes, { headers: { "content-type": response.headers.get("content-type") || "", "x-nexus-hash": hash } }));
}

self.addEventListener("install", (event) => {
  event.waitUntil((async () => {
    const older = await olderCaches();
    const cache = await caches.open(SHELL);
    // An update is complete before it is offered; a first visit leaves the late files for after the start.
    const want = FILES.filter((file) => older.length || !file[4]);
    const total = want.reduce((n, file) => n + file[2], 0);
    let done = 0;
    await Promise.all(want.map(async (file) => {
      await keep(cache, file, older);
      done += file[2];
      for (const client of await self.clients.matchAll({ type: "window", includeUncontrolled: true })) client.postMessage({ type: "progress", done, total });
    }));
    // The worker before this scheme has no way to ask for the new one, so take over from it at once.
    if (older.some((name) => name.startsWith("nexus-rune-pwa-"))) await self.skipWaiting();
  })());
});

self.addEventListener("activate", (event) => event.waitUntil(self.clients.claim()));

self.addEventListener("message", (event) => {
  const data = event.data || {};
  if (data.type === "activate") {
    event.waitUntil(self.clients.matchAll({ type: "window" }).then((open) => (data.force || open.length <= 1 ? self.skipWaiting() : null)));
  } else if (data.type === "started" && data.v === VERSION) {
    event.waitUntil((async () => {
      // The app asks for its fonts right after its first frame; give that request time to fill the cache.
      // A newer build cannot activate while this worker is busy, so stop waiting as soon as one shows up.
      for (let i = 0; i < 16; i++) {
        if (self.registration.installing || self.registration.waiting) return;
        await new Promise((done) => setTimeout(done, 500));
      }
      const older = await olderCaches();
      const cache = await caches.open(SHELL);
      await Promise.all(FILES.map((file) => keep(cache, file, older)));
      if (self.registration.installing || self.registration.waiting) return;
      await Promise.all((await olderCaches()).map((name) => caches.delete(name)));
    })().catch(() => {}));
  }
});

// Cache first, so an installed app starts without touching the network, also when the computer is unreachable.
self.addEventListener("fetch", (event) => {
  const request = event.request;
  const url = new URL(request.url);
  if (request.method !== "GET" || url.origin !== self.location.origin) return;
  if (url.pathname === "/api" || url.pathname.startsWith("/api/") || url.pathname === "/inspector") return;
  const page = request.mode === "navigate" && (url.pathname === "/" || url.pathname === "/index.html");
  const name = page ? "index.html" : url.pathname.slice(1);
  const file = FILES.find((f) => f[0] === name);
  if (!file) return;
  event.respondWith((async () => {
    const key = page ? "./" : "./" + name;
    try {
      const cache = await caches.open(SHELL);
      const cached = await cache.match(key);
      if (cached) return cached;
      await keep(cache, file, []);
      return await cache.match(key);
    } catch {
      return fetch(request);
    }
  })());
});

// Web Push (Core's /api/push/*): the payload is the same JSON NSH's worker uses.
self.addEventListener("push", (event) => {
  let data = {};
  try { data = event.data ? event.data.json() : {}; } catch { data = { body: event.data ? event.data.text() : "" }; }
  const title = data.title || "Nexus";
  const body = data.body || "";
  event.waitUntil(self.registration.showNotification(title, {
    body,
    tag: data.tag || undefined,
    data: { sessionId: data.sessionId ?? null, kind: data.kind ?? null },
    icon: "icons/pwa-192.png",
    badge: "icons/pwa-192.png",
  }));
});

self.addEventListener("notificationclick", (event) => {
  event.notification.close();
  const sessionId = event.notification.data?.sessionId ?? null;
  const target = sessionId ? "/?session=" + encodeURIComponent(sessionId) : "/";
  event.waitUntil((async () => {
    const clientList = await self.clients.matchAll({ type: "window", includeUncontrolled: true });
    for (const client of clientList) {
      await client.focus();
      if (client.navigate) await client.navigate(target);
      return;
    }
    await self.clients.openWindow(target);
  })());
});
`;
fs.writeFileSync(path.join(appDir, "sw.js"), sw);
await compress("sw.js");

console.log(`pwa-assets: manifest.webmanifest, sw.js and icons written to ${appDir}`);
