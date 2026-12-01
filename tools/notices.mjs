// Writes the third-party notices of a release: every open-source component
// linked into its programs for one target, with its license and copyright
// texts, as one text file.
//
//   node tools/notices.mjs --triple x86_64-pc-windows-msvc --out THIRD-PARTY-NOTICES.txt
//
// The crates are those `cargo metadata --locked` resolves for the target
// from the programs of a package along the dependencies that are linked
// into them (not what only build scripts, tests and benchmarks use). The
// texts are the license files each crate carries in the registry's copy
// of its sources, those of code it bundles included (the allocator's and
// the cryptography's C sources). A crate that carries no license file is
// given the standard text of the license its manifest names, under the
// authors its manifest names. The Rust standard library, which every
// program links, is added from the toolchain's own documentation.
//
// A text that many crates share is written once, at the end, and each
// crate names it. The script fails when a linked crate has neither a
// license file nor a license it has a standard text for: a package is not
// made without the notices of everything in it.
import { execFileSync } from 'node:child_process';
import crypto from 'node:crypto';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const args = process.argv.slice(2);
const option = (name, fallback) => { const i = args.indexOf(name); return i < 0 ? fallback : args[i + 1]; };
const triple = option('--triple');
const out = option('--out');
if (!triple || !out) {
  console.error('usage: node tools/notices.mjs --triple <rust target> --out <file>');
  process.exit(2);
}

function tool(name) {
  const home = path.join(os.homedir(), '.cargo', 'bin', process.platform === 'win32' ? `${name}.exe` : name);
  return fs.existsSync(home) ? home : name;
}

const meta = JSON.parse(execFileSync(
  tool('cargo'),
  ['metadata', '--locked', '--offline', '--format-version', '1', '--filter-platform', triple],
  { cwd: root, maxBuffer: 1 << 28, encoding: 'utf8' },
));
const byId = new Map(meta.packages.map(p => [p.id, p]));
const nodes = new Map(meta.resolve.nodes.map(n => [n.id, n]));
const own = new Set(meta.workspace_members);

// What is linked into the programs: along normal dependencies only.
const SHIPPED = ['saltydb-server'];
const linked = new Set();
const walk = meta.packages.filter(p => own.has(p.id) && SHIPPED.includes(p.name)).map(p => p.id);
if (walk.length !== SHIPPED.length) throw new Error('a program of the package is not in the workspace: ' + SHIPPED.join(', '));
while (walk.length) {
  const id = walk.pop();
  if (linked.has(id)) continue;
  linked.add(id);
  for (const d of nodes.get(id)?.deps ?? []) {
    if (d.dep_kinds.some(k => k.kind === null || k.kind === 'normal')) walk.push(d.pkg);
  }
}
const crates = [...linked].map(id => byId.get(id)).filter(p => !own.has(p.id))
  .sort((a, b) => a.name.localeCompare(b.name) || a.version.localeCompare(b.version));

// The license files of a crate: its own and those of sources it bundles.
const LICENSE_FILE = /^(licen[sc]e|copying|copyright|notice|unlicense|patents)([-_.].*)?$/i;
const SKIP_DIR = new Set(['target', '.git', 'tests', 'test', 'benches', 'examples', 'fuzz', 'node_modules', 'docs', 'doc']);
function licenseFiles(dir, depth = 0, found = []) {
  let entries;
  try { entries = fs.readdirSync(dir, { withFileTypes: true }); } catch { return found; }
  for (const e of entries.sort((a, b) => a.name.localeCompare(b.name))) {
    const full = path.join(dir, e.name);
    if (e.isDirectory()) {
      // (A folder of licenses, as some crates keep them.)
      if (depth < 5 && !SKIP_DIR.has(e.name.toLowerCase())) licenseFiles(full, depth + 1, found);
    } else if (LICENSE_FILE.test(e.name) && !/\.(rs|c|h|cc|py|toml|json)$/i.test(e.name)) {
      if (fs.statSync(full).size <= 1 << 20) found.push(full);
    }
  }
  return found;
}

const texts = new Map(); // hash -> { id, text, names }
const normal = t => t.replace(/\r\n/g, '\n').replace(/[ \t]+$/gm, '').trim();
function keep(text, name) {
  const t = normal(text);
  const hash = crypto.createHash('sha256').update(t).digest('hex');
  let entry = texts.get(hash);
  if (!entry) {
    entry = { id: `T${texts.size + 1}`, text: t, names: new Set() };
    texts.set(hash, entry);
  }
  entry.names.add(name);
  return entry.id;
}

// Standard texts, for a crate that names a license and carries no file.
const MIT = holders => `MIT License

Copyright (c) ${holders}

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.`;
const BSD3 = holders => `BSD 3-Clause License

Copyright (c) ${holders}. All rights reserved.

Redistribution and use in source and binary forms, with or without
modification, are permitted provided that the following conditions are met:

1. Redistributions of source code must retain the above copyright notice, this
   list of conditions and the following disclaimer.

2. Redistributions in binary form must reproduce the above copyright notice,
   this list of conditions and the following disclaimer in the documentation
   and/or other materials provided with the distribution.

3. Neither the name of the copyright holder nor the names of its
   contributors may be used to endorse or promote products derived from
   this software without specific prior written permission.

THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS "AS IS"
AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE
IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE ARE
DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT HOLDER OR CONTRIBUTORS BE LIABLE
FOR ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR CONSEQUENTIAL
DAMAGES (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR
SERVICES; LOSS OF USE, DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER
CAUSED AND ON ANY THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY,
OR TORT (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE
OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.`;
// (The Apache License 2.0 as a crate of the build carries it.)
let apache = null;

const sections = [];
const without = [];
for (const p of crates) {
  const dir = path.dirname(p.manifest_path);
  const files = licenseFiles(dir);
  const ids = [];
  for (const f of files) {
    const text = fs.readFileSync(f, 'utf8');
    const rel = path.relative(dir, f).replace(/\\/g, '/');
    ids.push(`${rel} (${keep(text, rel)})`);
    if (!apache && /^LICENSE-APACHE/i.test(path.basename(f)) && /Apache License\s+Version 2\.0/.test(text) && text.length > 9000) apache = text;
  }
  sections.push({ p, ids, files: files.length });
  if (!files.length) without.push(p);
}
for (const p of without) {
  const s = sections.find(x => x.p === p);
  const holders = (p.authors ?? []).map(a => a.replace(/\s*<[^>]*>/, '')).join(', ') || `the ${p.name} authors`;
  const license = p.license ?? '';
  if (/\bMIT\b/.test(license)) {
    s.ids.push(`standard MIT text, under the authors its manifest names (${keep(MIT(holders), 'MIT')})`);
  } else if (/BSD-3-Clause/.test(license)) {
    s.ids.push(`standard BSD-3-Clause text, under the authors its manifest names (${keep(BSD3(holders), 'BSD-3-Clause')})`);
  } else if (/Apache-2\.0/.test(license) && apache) {
    s.ids.push(`standard Apache-2.0 text (${keep(apache, 'LICENSE-APACHE')}); Copyright (c) ${holders}`);
  } else {
    throw new Error(`${p.name} ${p.version} (${license || 'no license named'}) carries no license file and none can be supplied: add its text to tools/notices.mjs`);
  }
}

// The Rust standard library, from the toolchain that builds the programs.
let std = '';
{
  let version = 'unknown version';
  let docs = null;
  try {
    version = execFileSync(tool('rustc'), ['--version'], { encoding: 'utf8' }).trim();
    docs = path.join(execFileSync(tool('rustc'), ['--print', 'sysroot'], { encoding: 'utf8' }).trim(), 'share', 'doc', 'rust');
  } catch { /* (No toolchain here: the standard texts below.) */ }
  const ids = [];
  for (const name of ['COPYRIGHT', 'LICENSE-MIT', 'LICENSE-APACHE']) {
    const f = docs && path.join(docs, name);
    if (f && fs.existsSync(f)) ids.push(`${name} (${keep(fs.readFileSync(f, 'utf8'), name)})`);
  }
  if (!ids.length) {
    ids.push(`standard MIT text (${keep(MIT('The Rust Project Contributors'), 'MIT')})`);
    if (apache) ids.push(`standard Apache-2.0 text (${keep(apache, 'LICENSE-APACHE')})`);
  }
  std = [
    `Rust standard library (std, core, alloc and what they are built from) - ${version}`,
    '  License: MIT OR Apache-2.0',
    '  Copyright (c) The Rust Project Contributors',
    '  Source: https://github.com/rust-lang/rust',
    `  Texts: ${ids.join('; ')}`,
  ].join('\n');
}

const rule = '='.repeat(78);
const lines = [
  'THIRD-PARTY NOTICES',
  '',
  `SalTyDB's programs for ${triple} are built from the open-source components listed`,
  'below. Each is used under the license it names; where a component offers a',
  'choice of licenses ("OR"), SalTyDB uses it under the first one that applies to',
  'it here. The license texts and copyright notices the components carry follow',
  'the list: a text shared by several components is given once, under the number',
  'the components name it by. This file is written by tools/notices.mjs.',
  '',
  `Components: ${crates.length + 1}`,
  '',
  rule,
  '',
  std,
  '',
];
for (const { p, ids } of sections) {
  lines.push(`${p.name} ${p.version}`);
  lines.push(`  License: ${p.license ?? 'see its texts'}`);
  const authors = (p.authors ?? []).map(a => a.replace(/\s*<[^>]*>/, '')).filter(Boolean);
  if (authors.length) lines.push(`  Authors: ${authors.join(', ')}`);
  if (p.repository) lines.push(`  Source: ${p.repository}`);
  lines.push(`  Texts: ${ids.join('; ')}`);
  lines.push('');
}
if (triple.includes('windows-msvc')) {
  lines.push('Microsoft C runtime (statically linked)');
  lines.push('  Redistributed under the terms of the Microsoft Visual Studio license for its');
  lines.push('  redistributable code. Copyright (c) Microsoft Corporation.');
  lines.push('');
}
lines.push(rule, '', 'LICENSE TEXTS AND COPYRIGHT NOTICES', '');
for (const entry of texts.values()) {
  lines.push(rule, `${entry.id}`, rule, '', entry.text, '');
}
fs.writeFileSync(out, lines.join('\n') + '\n');
console.log(`${out}: ${crates.length} crates and the standard library for ${triple}, ${texts.size} texts, ${without.length} without a license file of their own`);
