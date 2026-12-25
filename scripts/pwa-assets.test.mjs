// Tests for the Rune PWA assets: manifest, shell-only worker, Web Push handlers and the PWA marker.
//   node --test scripts/pwa-assets.test.mjs
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import crypto from "node:crypto";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import zlib from "node:zlib";

const here = path.dirname(fileURLToPath(import.meta.url));
const script = path.join(here, "pwa-assets.mjs");

function build() {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "nexus-rune-pwa-"));
  // The parts of Rune's generated page (web-build.sh) that are replaced.
  fs.writeFileSync(path.join(dir, "index.html"), `<!doctype html>
<html lang="en">
<title>Rune</title>
<style>html,body{margin:0}#status{font:16px system-ui;padding:24px}:focus-visible{outline:2px solid Highlight}</style>
<main id="status" aria-live="polite">Loading…</main>

<script type="module">
import init from './app.js?v=4d24ef95edbc4933';
try {
    await init({ module_or_path: './app_bg.wasm?v=6cfa37f06c60f3eb' });
    document.querySelector('#status').remove();
} catch (error) {
    document.querySelector('#status').textContent = String(error);
}
</script>
</html>
`);
  fs.writeFileSync(path.join(dir, "app.js"), "export default async () => {};\n".repeat(100));
  fs.writeFileSync(path.join(dir, "app_bg.wasm"), Buffer.alloc(200_000, 7));
  fs.writeFileSync(path.join(dir, "Inter-Regular.ttf"), Buffer.alloc(5000, 3));
  execFileSync(process.execPath, [script, dir], { stdio: "pipe" });
  const read = (name) => fs.readFileSync(path.join(dir, name), "utf8");
  return { dir, html: read("index.html"), sw: read("sw.js"), manifest: JSON.parse(read("manifest.webmanifest")) };
}

test("writes an installable manifest and icons", () => {
  const { dir, manifest } = build();
  assert.equal(manifest.display, "standalone");
  assert.equal(manifest.start_url, "./");
  assert.ok(manifest.icons.some((i) => i.sizes === "192x192"));
  assert.ok(fs.existsSync(path.join(dir, "icons", "pwa-180.png")));
  fs.rmSync(dir, { recursive: true, force: true });
});

test("the service worker owns Web Push and never caches the Core API", () => {
  const { dir, sw } = build();
  assert.match(sw, /addEventListener\("push"/);
  assert.match(sw, /showNotification/);
  assert.match(sw, /addEventListener\("notificationclick"/);
  assert.match(sw, /session=\"/);
  assert.match(sw, /startsWith\("\/api\/"\)/);
  fs.rmSync(dir, { recursive: true, force: true });
});

// The worker's file list: [path, size, bytes sent, hash, late].
const listed = (sw) => JSON.parse(sw.match(/const FILES = (\[.*\]);/)[1]);

test("the worker lists one build's files with sizes, hashes and what may wait", () => {
  const { dir, sw } = build();
  assert.match(sw, /const VERSION = "[0-9a-f]{12}"/);
  const files = Object.fromEntries(listed(sw).map((f) => [f[0], f]));
  for (const name of ["index.html", "app.js", "app_bg.wasm", "Inter-Regular.ttf"]) {
    const bytes = fs.readFileSync(path.join(dir, name));
    assert.equal(files[name][1], bytes.length);
    assert.equal(files[name][3], crypto.createHash("sha256").update(bytes).digest("hex").slice(0, 16));
  }
  assert.equal(files["Inter-Regular.ttf"][4], 1);
  assert.equal(files["app_bg.wasm"][4], 0);
  fs.rmSync(dir, { recursive: true, force: true });
});

test("writes brotli and gzip files that match the originals", () => {
  const { dir, sw } = build();
  for (const name of ["index.html", "app.js", "app_bg.wasm", "sw.js"]) {
    const bytes = fs.readFileSync(path.join(dir, name));
    assert.deepEqual(zlib.brotliDecompressSync(fs.readFileSync(path.join(dir, `${name}.br`))), bytes);
    assert.deepEqual(zlib.gunzipSync(fs.readFileSync(path.join(dir, `${name}.gz`))), bytes);
  }
  const wasm = listed(sw).find((f) => f[0] === "app_bg.wasm");
  assert.equal(wasm[2], fs.statSync(path.join(dir, "app_bg.wasm.br")).size);
  assert.ok(!listed(sw).some((f) => /\.(br|gz)$/.test(f[0])));
  fs.rmSync(dir, { recursive: true, force: true });
});

test("the loading screen replaces Rune's, is small, and knows the decoded sizes", () => {
  const { dir, html, sw } = build();
  assert.doesNotMatch(html, /Loading…|await init\(\);/);
  assert.match(html, /:focus-visible/);
  assert.doesNotMatch(html, /#status\{font:16px/);
  assert.match(html, /role="progressbar"/);
  assert.match(html, /Try again/);
  assert.match(html, /prefers-color-scheme:dark/);
  assert.match(html, /prefers-reduced-motion:reduce/);
  const screen = html.match(/<style data-nexus-boot>.*?<\/style>/s)[0] + html.match(/<div id="status">.*<\/div>/)[0];
  assert.ok(Buffer.byteLength(screen) < 10_000);
  assert.ok(fs.statSync(path.join(dir, "index.html.br")).size < 10_000);
  const call = JSON.parse(html.match(/\nboot\((\{.*\})\);\n/)[1]);
  assert.ok(sw.includes(`const VERSION = "${call.v}"`));
  assert.equal(call.files.find((f) => f[0] === "app_bg.wasm")[1], 200_000);
  new Function(html.match(/<script type="module" data-nexus-boot>\n(.*?)<\/script>/s)[1]);
  new Function(sw);
  fs.rmSync(dir, { recursive: true, force: true });
});

test("the page pins the document and resets any focus scroll", () => {
  const { dir, html } = build();
  assert.match(html, /html,body\{position:fixed;inset:0/);
  assert.match(html, /overscroll-behavior:none/);
  assert.match(html, /addEventListener\("focusin",lock/);
  assert.match(html, /visualViewport\.addEventListener\("scroll",lock/);
  assert.match(html, /window\.scrollTo\(0,0\)/);
  fs.rmSync(dir, { recursive: true, force: true });
});

test("the page carries the PWA marker, manifest link and standalone meta", () => {
  const { dir, html } = build();
  assert.match(html, /window\.__NEXUS_PWA__\s*=\s*true/);
  assert.match(html, /rel="manifest" href="manifest.webmanifest"/);
  assert.match(html, /apple-mobile-web-app-capable/);
  fs.rmSync(dir, { recursive: true, force: true });
});

test("cached JS snippets are served from the shell, and a new build waits and keeps the old cache until it has started", () => {
  const { dir, sw } = build();
  assert.ok(listed(sw).every((f) => f[0].length > 0));
  // Only the takeover from the old worker and an explicit request skip the wait.
  assert.equal(sw.match(/skipWaiting\(\)/g).length, 2);
  assert.match(sw, /data\.type === "started"[\s\S]*caches\.delete/);
  // The wait after a start ends when a newer build appears, or that build could not activate at the next start.
  assert.match(sw, /for \(let i = 0; i < 16; i\+\+\) \{\s*if \(self\.registration\.installing \|\| self\.registration\.waiting\) return;/);
  assert.doesNotMatch(sw.match(/addEventListener\("activate".*$/m)[0], /delete/);
  fs.rmSync(dir, { recursive: true, force: true });
});

// The app's inline JS is only parsed in a browser; a duplicate declaration there stops every start.
test("the web shell's inline JavaScript parses", () => {
  const source = fs.readFileSync(path.join(here, "..", "src", "web_shell.rs"), "utf8");
  const blocks = [...source.matchAll(/inline_js = r#"\n(.*?)"#/gs)];
  assert.ok(blocks.length > 0);
  for (const [, js] of blocks) new Function(js.replaceAll(/^export /gm, ""));
});
