// A measurement, not a test of this repository: runs TM1py's own test suite (the Tests folder of
// its source, which is not in this repository), file by file, against a SalTyDB server started
// for the run, and writes each file's pytest log and JUnit XML into <out folder>. The suite closes
// sessions, disconnects users and deletes objects by fixed names: the server is one made for the
// run, on a free port, with a temporary data folder, and is stopped afterwards. A config.ini with
// the run's password is written into the Tests folder for the run and removed again.
//
//   node tools/clients/tm1py-suite.mjs <server binary> <TM1py Tests folder> <python> <out folder>
//        [minutes a file may take: 20] [regular expression of the files to run: .] [relaxed]
//
// "relaxed" starts the server with Engine.MdxStrictNames off and Security.PasswordMinimumLength 0
// (TM1py's tests write [Dimension].[Element] in MDX and use short passwords).
// Then: node tools/clients/tm1py-suite-stats.mjs <out folder> [--list]  (counts, failures by cause)
import { spawn } from 'node:child_process';
import { mkdtempSync, writeFileSync, rmSync, readdirSync, existsSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import net from 'node:net';
import { randomBytes } from 'node:crypto';
import { configuration } from './run.mjs';

const [bin, tests, python, out, minutes = '20', only = '.', relaxed = ''] = process.argv.slice(2);
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const freePort = () => new Promise((done, failed) => { const s = net.createServer(); s.once('error', failed); s.listen(0, '127.0.0.1', () => { const { port } = s.address(); s.close(() => done(port)); }); });

const folder = mkdtempSync(join(tmpdir(), 'saltydb-own-'));
const port = await freePort();
const password = randomBytes(18).toString('base64url');
const cfg = configuration({ port, folder, password });
if (relaxed === 'relaxed') { cfg.Databases[0].Engine = { MdxStrictNames: false }; cfg.Databases[0].Security.PasswordMinimumLength = 0; cfg.Databases[0].Security.PasswordDenyCommon = false; }
writeFileSync(join(folder, 'saltydb.json'), JSON.stringify(cfg, null, 2));
console.log('config: ' + JSON.stringify({ ...cfg, Databases: cfg.Databases.map((d) => ({ ...d, Security: { ...d.Security, AdminPassword: '***' } })) }));
const server = spawn(bin, ['--config', join(folder, 'saltydb.json')], { stdio: 'ignore', windowsHide: true });
let exited;
server.once('exit', (c, s) => { exited = c ?? s; });
console.log(`server pid ${server.pid} on ${port}`);
const config = join(tests, 'config.ini');
try {
  const auth = `Basic ${Buffer.from(`Admin:${password}`).toString('base64')}`;
  const until = Date.now() + 60000;
  for (;;) {
    const up = await fetch(`http://127.0.0.1:${port}/api/v1/Configuration`, { headers: { authorization: auth } }).then((r) => r.status === 200, () => false);
    if (up) break;
    if (exited !== undefined || Date.now() > until) throw new Error('server not up');
    await sleep(200);
  }
  writeFileSync(config, `[tm1srv01]\naddress=127.0.0.1\nport=${port}\nssl=False\nuser=Admin\npassword=${password}\n`);
  const files = readdirSync(tests).filter((f) => /_test\.py$/.test(f) && new RegExp(only).test(f)).sort();
  for (const f of files) {
    if (exited !== undefined) { console.log(`${f}: SERVER ENDED (${exited})`); break; }
    const started = Date.now();
    const xml = join(out, f.replace(/\.py$/, '.xml'));
    const log = join(out, f.replace(/\.py$/, '.log'));
    const result = await new Promise((resolved) => {
      const child = spawn(python, ['-I', '-B', '-m', 'pytest', '-p', 'no:cacheprovider', '-q', '-W', 'ignore', '--tb=line', '-rN', `--junitxml=${xml}`, join(tests, f)], { cwd: tests, stdio: ['ignore', 'pipe', 'pipe'], windowsHide: true });
      let text = '';
      child.stdout.on('data', (c) => { text += c; });
      child.stderr.on('data', (c) => { text += c; });
      const timer = setTimeout(() => { child.kill(); resolved({ status: 'TIMEOUT', text }); }, Number(minutes) * 60000);
      child.once('exit', (code) => { clearTimeout(timer); resolved({ status: code, text }); });
    });
    writeFileSync(log, result.text);
    const last = result.text.trim().split('\n').pop();
    console.log(`${f}: ${result.status} in ${Math.round((Date.now() - started) / 1000)}s: ${last}`);
  }
} finally {
  if (existsSync(config)) rmSync(config);
  if (exited === undefined) { const gone = new Promise((r) => server.once('exit', r)); server.kill(); await Promise.race([gone, sleep(10000)]); }
  for (let i = 0; i < 20; i++) { try { rmSync(folder, { recursive: true, force: true }); break; } catch { await sleep(250); } }
  console.log('server stopped, folder removed');
}
