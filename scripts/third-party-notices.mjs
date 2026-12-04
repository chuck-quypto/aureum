// Writes THIRD-PARTY-NOTICES.txt for one release target: every Rust crate and npm
// package compiled into the app, with its license expression and the license and
// notice files it ships. The release workflow runs it on each platform and attaches
// the result to the release. Usage: node scripts/third-party-notices.mjs <rust-target> [out]
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { existsSync, readFileSync, readdirSync, writeFileSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';

const root = resolve(import.meta.dirname, '..');
const [target, out = join(root, 'THIRD-PARTY-NOTICES.txt')] = process.argv.slice(2);
assert(target, 'Pass the Rust target, such as x86_64-pc-windows-msvc or aarch64-apple-darwin');

const LICENSE_FILE = /^(licen[cs]e|copying|notice|copyright|unlicense|authors)([-._].*)?$/i;
const licenseFiles = dir => existsSync(dir)
  ? readdirSync(dir, { withFileTypes: true }).filter(e => e.isFile() && LICENSE_FILE.test(e.name)).map(e => e.name).sort()
  : [];
const section = (title, license, dir, extra = []) => {
  const files = [...licenseFiles(dir).map(f => join(dir, f)), ...extra.filter(existsSync)];
  const texts = files.map(f => `--- ${f.slice(dir.length + 1) || f}\n${readFileSync(f, 'utf8').trim()}\n`);
  return `${'='.repeat(78)}\n${title}\nLicense: ${license || 'see files below'}\n\n${texts.join('\n') || '(no license file shipped; see the license expression above)\n'}`;
};

// Rust: the desktop crate's normal (non-dev) dependency graph for this target.
const metadata = JSON.parse(execFileSync('cargo', ['metadata', '--manifest-path', join(root, 'src-tauri/Cargo.toml'),
  '--format-version', '1', '--locked', '--filter-platform', target], { encoding: 'utf8', maxBuffer: 64 * 1024 * 1024 }));
const nodes = new Map(metadata.resolve.nodes.map(n => [n.id, n]));
const used = new Set();
const visit = id => {
  if (used.has(id)) return;
  used.add(id);
  for (const dep of nodes.get(id)?.deps ?? []) if (dep.dep_kinds.some(k => k.kind !== 'dev')) visit(dep.pkg);
};
visit(metadata.resolve.root);
const workspace = new Set(metadata.workspace_members);
const crates = metadata.packages.filter(p => used.has(p.id) && !workspace.has(p.id))
  .sort((a, b) => `${a.name}@${a.version}`.localeCompare(`${b.name}@${b.version}`));
// Bundled C libraries carry their own licenses inside the -sys crates.
const bundled = { 'libsqlite3-sys': ['sqlcipher/LICENSE', 'sqlcipher/LICENSE.md', 'sqlite3/LICENSE'], 'openssl-src': ['openssl/LICENSE.txt'] };
const rust = crates.map(p => {
  const dir = dirname(p.manifest_path);
  return section(`${p.name} ${p.version} (Rust crate)`, p.license, dir, (bundled[p.name] ?? []).map(f => join(dir, f)));
});

// npm: packages that end up in the frontend bundle (everything not marked dev).
const lock = JSON.parse(readFileSync(join(root, 'package-lock.json'), 'utf8'));
const npm = Object.entries(lock.packages)
  .filter(([path, info]) => path.startsWith('node_modules/') && !info.dev && !info.optional)
  .map(([path, info]) => [path.slice(path.lastIndexOf('node_modules/') + 13), info, join(root, path)])
  .sort(([a], [b]) => a.localeCompare(b))
  .map(([name, info, dir]) => section(`${name} ${info.version} (npm package)`, info.license, dir));

const header = `Third-party notices for Aureum (${target})

Aureum is licensed under the Apache License 2.0 (see LICENSE). It includes the
open-source components listed below, each under its own license. Fonts bundled in
frontend/public/brand/fonts carry their licenses beside them.

`;
writeFileSync(out, header + [...rust, ...npm].join('\n'));
console.log(`Wrote ${out}: ${rust.length} crates, ${npm.length} npm packages`);
