// Writes the software bill of materials of a release: the crates its
// programs are built from for one target, as CycloneDX 1.5 JSON.
//
//   node tools/sbom.mjs --triple x86_64-pc-windows-msvc --out sbom.cdx.json
//
// The crates are those `cargo metadata --locked` resolves for the target
// from the programs of a package, without what only tests and benchmarks
// use; versions and checksums are Cargo.lock's (the release is built with
// --locked, so they are what was built). A crate that only takes part in
// the build (a build script's dependency) has the scope "excluded". The
// standard library, the C sources bundled by the allocator's and the
// cryptography's crates and, on Windows, the C runtime are added: no crate
// names them. The license texts are in THIRD-PARTY-NOTICES.txt
// (tools/notices.mjs).
import { execFileSync } from 'node:child_process';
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
  console.error('usage: node tools/sbom.mjs --triple <rust target> --out <file>');
  process.exit(2);
}

function findCargo() {
  const home = path.join(os.homedir(), '.cargo', 'bin', process.platform === 'win32' ? 'cargo.exe' : 'cargo');
  return fs.existsSync(home) ? home : 'cargo';
}

const meta = JSON.parse(execFileSync(
  findCargo(),
  ['metadata', '--locked', '--offline', '--format-version', '1', '--filter-platform', triple],
  { cwd: root, maxBuffer: 1 << 28, encoding: 'utf8' },
));
const byId = new Map(meta.packages.map(p => [p.id, p]));
const nodes = new Map(meta.resolve.nodes.map(n => [n.id, n]));

// What the programs are built from: from the workspace's members, along
// the dependencies a build of the programs takes (not the tests'). Of
// those, `linked` are what ends up in the programs (reached without a
// build script's dependencies): the others only take part in the build.
const used = new Set();
const linked = new Set();
const edges = new Map();
// (The programs of a package: the training program is not shipped.)
const SHIPPED = ['saltydb-server'];
const walk = meta.packages.filter(p => meta.workspace_members.includes(p.id) && SHIPPED.includes(p.name)).map(p => p.id);
if (walk.length !== SHIPPED.length) throw new Error('a program of the package is not in the workspace: ' + SHIPPED.join(', '));
{
  const reach = [...walk];
  while (reach.length) {
    const id = reach.pop();
    if (linked.has(id)) continue;
    linked.add(id);
    for (const d of nodes.get(id)?.deps ?? []) {
      if (d.dep_kinds.some(k => k.kind === null || k.kind === 'normal')) reach.push(d.pkg);
    }
  }
}
while (walk.length) {
  const id = walk.pop();
  if (used.has(id)) continue;
  used.add(id);
  const deps = (nodes.get(id)?.deps ?? [])
    .filter(d => d.dep_kinds.some(k => k.kind !== 'dev'))
    .map(d => d.pkg);
  edges.set(id, deps);
  walk.push(...deps);
}

// Checksums as Cargo.lock holds them (crates from the registry).
const checksums = new Map();
const lock = fs.readFileSync(path.join(root, 'Cargo.lock'), 'utf8');
for (const block of lock.split('[[package]]').slice(1)) {
  const field = name => block.match(new RegExp(`^${name} = "([^"]+)"`, 'm'))?.[1];
  if (field('checksum')) checksums.set(`${field('name')}@${field('version')}`, field('checksum'));
}

const ref = p => `pkg:cargo/${p.name}@${p.version}`;
const own = new Set(meta.workspace_members);
const version = meta.packages.find(p => own.has(p.id) && p.name === 'saltydb-server')?.version
  ?? byId.get(meta.workspace_members[0]).version;
const component = p => {
  const c = { type: own.has(p.id) ? 'application' : 'library', 'bom-ref': ref(p), name: p.name, version: p.version, purl: ref(p) };
  if (p.license) c.licenses = [{ expression: p.license }];
  const sum = checksums.get(`${p.name}@${p.version}`);
  if (sum) c.hashes = [{ alg: 'SHA-256', content: sum }];
  if (p.repository) c.externalReferences = [{ type: 'vcs', url: p.repository }];
  // (Used by the build and not part of what is shipped.)
  if (!linked.has(p.id)) c.scope = 'excluded';
  return c;
};
// What is in the programs and is no crate of its own: the standard
// library of the toolchain, the C sources two crates bundle, and on
// Windows the C runtime linked in.
const extras = [];
{
  let rustc = 'unknown';
  try { rustc = execFileSync(findCargo().replace(/cargo(\.exe)?$/, 'rustc$1'), ['--version'], { encoding: 'utf8' }).trim().split(' ')[1]; } catch { /* (As it is.) */ }
  extras.push({
    type: 'library', 'bom-ref': `rust-std@${rustc}`, name: 'Rust standard library', version: rustc,
    licenses: [{ expression: 'MIT OR Apache-2.0' }], externalReferences: [{ type: 'vcs', url: 'https://github.com/rust-lang/rust' }],
  });
  const has = name => [...linked].map(id => byId.get(id)).find(p => p.name === name);
  const mi = has('libmimalloc-sys');
  if (mi) extras.push({
    type: 'library', 'bom-ref': `mimalloc-c@${mi.version}`, name: 'mimalloc (C sources bundled by libmimalloc-sys)', version: mi.version,
    licenses: [{ expression: 'MIT' }], externalReferences: [{ type: 'vcs', url: 'https://github.com/microsoft/mimalloc' }],
  });
  const ring = has('ring');
  if (ring) {
    extras.push({
      type: 'library', 'bom-ref': `boringssl-in-ring@${ring.version}`, name: 'BoringSSL (C and assembly sources bundled by ring)', version: ring.version,
      licenses: [{ expression: 'Apache-2.0 AND ISC' }], externalReferences: [{ type: 'vcs', url: 'https://boringssl.googlesource.com/boringssl' }],
    });
    extras.push({
      type: 'library', 'bom-ref': `fiat-crypto-in-ring@${ring.version}`, name: 'fiat-crypto (generated field arithmetic bundled by ring)', version: ring.version,
      licenses: [{ expression: 'MIT OR Apache-2.0 OR BSD-1-Clause' }], externalReferences: [{ type: 'vcs', url: 'https://github.com/mit-plv/fiat-crypto' }],
    });
  }
  if (triple.includes('windows-msvc')) extras.push({
    type: 'library', 'bom-ref': 'msvc-crt', name: 'Microsoft C runtime (statically linked)',
    licenses: [{ license: { name: 'Microsoft Visual Studio redistributable code terms' } }],
  });
}
const packages = [...used].map(id => byId.get(id)).sort((a, b) => a.name.localeCompare(b.name) || a.version.localeCompare(b.version));
const bom = {
  bomFormat: 'CycloneDX',
  specVersion: '1.5',
  version: 1,
  metadata: {
    timestamp: new Date().toISOString(),
    component: { type: 'application', 'bom-ref': `saltydb@${version}`, name: 'saltydb', version },
    properties: [{ name: 'rust:target', value: triple }],
  },
  components: [...packages.map(component), ...extras],
  dependencies: [
    { ref: `saltydb@${version}`, dependsOn: packages.filter(p => own.has(p.id)).map(ref).sort() },
    ...packages.map(p => ({ ref: ref(p), dependsOn: [...new Set(edges.get(p.id).map(id => ref(byId.get(id))))].sort() })),
  ],
};
fs.writeFileSync(out, JSON.stringify(bom, null, 2) + '\n');
console.log(`${out}: ${packages.length} crates for ${triple}`);
