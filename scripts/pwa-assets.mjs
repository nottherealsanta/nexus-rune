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

// The service worker's cache is versioned by the bytes of everything it precaches, so a new build always
// installs a new worker and a new cache; an unchanged build never invalidates the offline copy.
function shellFiles(dir, base = "") {
  const files = [];
  for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
    if (entry.name.startsWith(".") || entry.name === "sw.js") continue;
    const rel = base ? `${base}/${entry.name}` : entry.name;
    if (entry.isDirectory()) files.push(...shellFiles(path.join(dir, entry.name), rel));
    else if (entry.name !== "app.d.ts" && entry.name !== "app_bg.wasm.d.ts") files.push(rel);
  }
  return files.sort();
}
const files = shellFiles(appDir);
const version = crypto.createHash("sha256");
for (const rel of files) version.update(rel).update(fs.readFileSync(path.join(appDir, rel)));
const shellVersion = version.digest("hex").slice(0, 12);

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

const sw = `// Nexus phone PWA service worker for the Rune client (plans/64 step 8b).
// /api/* is the Core event stream and every Core request: never intercepted, never cached.
// The shell is precached under a version derived from its own bytes. A build's page, wasm, JS and fonts
// therefore come from one cache and stay consistent; a new build installs a new worker and cache.
const SHELL = "nexus-rune-pwa-${shellVersion}";
const SHELL_FILES = ${JSON.stringify(["./", ...files.map((f) => `./${f}`)], null, 2)};

self.addEventListener("install", (event) => {
  event.waitUntil(caches.open(SHELL).then((cache) => cache.addAll(SHELL_FILES)).catch(() => {}).then(() => self.skipWaiting()));
});

self.addEventListener("activate", (event) => {
  event.waitUntil(
    caches.keys()
      .then((keys) => Promise.all(keys.filter((key) => key !== SHELL).map((key) => caches.delete(key))))
      .then(() => self.clients.claim()),
  );
});

// Cache first for the versioned shell, so an installed app starts without touching the network. A new build
// replaces the whole cache through the worker version; /api/* always goes to Core.
self.addEventListener("fetch", (event) => {
  const request = event.request;
  const url = new URL(request.url);
  if (request.method !== "GET" || url.origin !== self.location.origin) return;
  if (url.pathname === "/api" || url.pathname.startsWith("/api/") || url.pathname === "/inspector") return;
  const shellAsset = /\\/(app_bg\\.wasm|app\\.js|snippets\\/.+\\.js|[^/]+\\.(ttf|otf))$/.test(url.pathname);
  if (request.mode !== "navigate" && !shellAsset) return;
  event.respondWith(
    (async () => {
      const cache = await caches.open(SHELL);
      const cached = await cache.match(request, { ignoreSearch: request.mode === "navigate" });
      if (cached) return cached;
      try {
        const response = await fetch(request);
        if (response.ok) cache.put(request, response.clone()).catch(() => {});
        return response;
      } catch {
        return (await cache.match("./")) ?? Response.error();
      }
    })(),
  );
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

let html = fs.readFileSync(path.join(appDir, "index.html"), "utf8");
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
  `<script>window.__NEXUS_PWA__=true;if("serviceWorker" in navigator)navigator.serviceWorker.register("/sw.js",{scope:"/"}).catch(()=>{})</script>`,
].join("\n");
html = html.replace(/<title>[^<]*<\/title>/, `<title>Nexus</title>\n${head}\n${html.includes("data-nexus-pwa-shell") ? "" : shellLock}`);
fs.writeFileSync(path.join(appDir, "index.html"), html);

console.log(`pwa-assets: manifest.webmanifest, sw.js and icons written to ${appDir}`);
