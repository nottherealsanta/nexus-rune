// Tests for the Rune PWA assets: manifest, shell-only worker, Web Push handlers and the PWA marker.
//   node --test scripts/pwa-assets.test.mjs
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";

const here = path.dirname(fileURLToPath(import.meta.url));
const script = path.join(here, "pwa-assets.mjs");

function build() {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "nexus-rune-pwa-"));
  fs.writeFileSync(path.join(dir, "index.html"), "<!doctype html><html><head><title>Rune</title></head><body></body></html>");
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

test("the worker precaches a shell versioned by its own bytes", () => {
  const { dir, sw } = build();
  assert.match(sw, /const SHELL = "nexus-rune-pwa-[0-9a-f]{12}"/);
  assert.match(sw, /cache\.addAll\(SHELL_FILES\)/);
  assert.match(sw, /const SHELL_FILES = \[\s*"\.\/"/);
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

test("cached JS snippets are served from the shell, and a new build drops the old cache", () => {
  const { dir, sw } = build();
  const pattern = new RegExp(sw.match(/const shellAsset = \/(.*)\/\.test/)[1]);
  assert.match("/snippets/rune-1a2b/inline0.js", pattern);
  assert.match("/snippets/rune-1a2b/src/web.js", pattern);
  assert.doesNotMatch("/other.js", pattern);
  assert.match(sw, /filter\(\(key\) => key !== SHELL\)/);
  assert.match(sw, /skipWaiting\(\)/);
  fs.rmSync(dir, { recursive: true, force: true });
});
