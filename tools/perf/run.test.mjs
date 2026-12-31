// The lines the measurement tests print, as the runner reads them.
//
//   node --test tools/perf/run.test.mjs
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const root = path.resolve(here, '..', '..');
const run = (...args) => spawnSync(process.execPath, [path.join(here, 'run.mjs'), ...args], { encoding: 'utf8' });

/** The line a `println!` of a test prints that begins so, its values filled in. */
function printed(file, begins, values) {
  const source = fs.readFileSync(path.join(root, file), 'utf8');
  const lines = [...source.matchAll(/println!\(\s*"([^"]*)"/g)].map(m => m[1]).filter(l => l.startsWith(begins));
  assert.equal(lines.length, 1, `${file}: ${begins}`);
  return lines[0].replace(/\{([^}:]*)[^}]*\}/g, (_, name) => values(name));
}

/** What the runner makes of a printed line before and after a change. */
function compared(dir, before, after) {
  const files = [before, after].map((line, i) => {
    const out = path.join(dir, `${i}.txt`);
    fs.writeFileSync(out, `${line}\n`);
    const metrics = JSON.parse(run('--parse', out).stdout);
    const file = path.join(dir, `${i}.json`);
    fs.writeFileSync(file, JSON.stringify({ started: '', commit: '', tests: { file: { status: 'ok' } }, metrics }));
    return file;
  });
  return run('--compare', ...files, '--gate-time');
}

test('times far below a millisecond are told when they grow tenfold', () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'perf-run-'));
  try {
    const lines = [
      ['crates/saltydb-core/tests/load_in_turns.rs', 'QUERY | ', 2, ms => name => (name === 'what' ? 'a change' : ms)],
      ['crates/saltydb-server/tests/write_perf.rs', '| {what} | {of} | {w} | ', 1,
        ms => name => ({ what: 'a server', of: 'a cell', w: 8, a_second: 9000 })[name] ?? ms * 1000],
    ];
    for (const [file, begins, worse, values] of lines) {
      const [before, after] = [0.04, 0.4].map(ms => printed(file, begins, values(ms)));
      const same = compared(dir, before, before);
      assert.equal(same.status, 0, same.stdout);
      const grown = compared(dir, before, after);
      assert.match(grown.stdout, new RegExp(`^${worse} worse \\(${worse} failing`, 'm'), `${file}: ${before}`);
      assert.equal(grown.status, 1, grown.stdout);
    }
  } finally {
    fs.rmSync(dir, { recursive: true });
  }
});
