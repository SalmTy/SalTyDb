// Runs the client products' test suites against a SalTyDB server that is
// started for the run and stopped after it.
//
//   node tools/clients/run.mjs [--bin <saltydb>] [--build] [--tools <folder>] [--python <python>]
//                              [--only <client>]... [--require <client>]... [--record <file.jsonl>] [--keep]
//
// What it does: finds the server binary (or builds it), takes a free port of
// this machine, writes a configuration into a new temporary folder (one
// database, Basic sign-in, an administrator whose password is made for the
// run, `Server.ReferenceClients` on), starts the server, waits until it
// answers, puts a small model into the database, runs each client's suite,
// then stops the server it started (no other process) and removes the folder.
// A suite's own temporary files (pytest's, which hold what a suite wrote for
// its client: a configuration with the run's password) are in that folder
// too. Interrupted (Ctrl+C, or a signal to end, as a cancelled job sends),
// it stops the suite and the server and removes the folder all the same; a
// driver that is killed outright cannot, and leaves the folder.
//
// `Server.ReferenceClients` is on because the clients need it: they read a
// TM1 version number out of `Configuration/ProductVersion` and look for the
// session under TM1's cookie name (docs/configuration.md, "Clients written
// for TM1"). A server without the setting is not what these suites test.
//
// A client whose program is not on this machine is not an error: its line
// says `NOT RUN: <reason>`. `--require <client>` makes it one (for CI).
// Exit status: 0 every suite that ran passed; 1 a suite failed, or a required
// one did not run, or the server did not start; 77 nothing ran.
//
// The client programs are not in the repository. They live in a tools folder
// (`--tools`, or SALTYDB_CLIENT_TOOLS; `saltydb-client-tools` beside the
// repository when neither is given): see tools/clients/README.md.
//
// Nothing here touches a server it did not start.
import { spawn, spawnSync } from 'node:child_process';
import { randomBytes } from 'node:crypto';
import { existsSync, mkdtempSync, rmSync, statSync, writeFileSync } from 'node:fs';
import net from 'node:net';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { ASSET as BEDROCK } from './bedrock/run.mjs';
import { MARK, record, toFile } from './record.mjs';

/// Neither passed (0) nor failed (1): no suite ran (as tools/docker).
export const NOTHING_RAN = 77;

/// The name of the database the server is started with, and the model put
/// into it before the suites run (invented names; the suites read them from
/// the environment and from here).
export const DATABASE = 'Zorblat';
export const MODEL = {
  dimensions: [
    { name: 'Quindle', elements: ['Quindle One', 'Quindle Two'], total: 'All Quindles' },
    { name: 'Vexmoor', elements: ['Vexcount', 'Vexweight'] },
  ],
  cube: 'Plimth',
  cells: [
    [['Quindle One', 'Vexcount'], 3],
    [['Quindle Two', 'Vexcount'], 4],
    [['Quindle One', 'Vexweight'], 12.5],
  ],
};

const here = dirname(fileURLToPath(import.meta.url));
export const REPOSITORY = resolve(here, '..', '..');

/// The clients, in the order they run. `program(env)` gives what to run, or
/// `{ absent: <reason> }` when the client is not on this machine.
export const CLIENTS = {
  tm1py: {
    title: 'TM1py (pytest scenarios of tools/clients/tm1py)',
    program({ python, probe = runs }) {
      if (!python) return { absent: 'no Python: give --python, or --tools <folder> with a venv in it (tools/clients/README.md)' };
      const missing = probe(python, ['-I', '-c', 'import TM1py, pytest']);
      if (missing) return { absent: `${python} cannot import TM1py and pytest (${missing}): pip install -r tools/clients/tm1py/requirements.txt` };
      // (-I: the interpreter takes no code from the folder it is run in;
      // -B and no cache: nothing is written into the repository.)
      return { command: python, args: ['-I', '-B', '-m', 'pytest', '-p', 'no:cacheprovider', '-q', join(here, 'tm1py')], pytest: true };
    },
  },
  rushti: {
    title: 'RushTI (a task file of tools/clients/rushti run by several workers)',
    program({ python, probe = runs }) {
      if (!python) return { absent: 'no Python: give --python, or --tools <folder> with a venv in it (tools/clients/README.md)' };
      const missing = probe(python, ['-I', '-c', 'import rushti.cli, TM1py, pytest']);
      if (missing) return { absent: `${python} cannot import rushti, TM1py and pytest (${missing}): pip install -r tools/clients/rushti/requirements.txt` };
      return { command: python, args: ['-I', '-B', '-m', 'pytest', '-p', 'no:cacheprovider', '-q', join(here, 'rushti')], pytest: true };
    },
  },
  bedrock: {
    title: 'bedrock (every process posted and compiled, a scenario of each family run)',
    program({ tools, bedrock, exists = existsSync }) {
      const file = bedrock ?? (tools ? join(tools, BEDROCK.folder, BEDROCK.file) : undefined);
      if (!file || !exists(file)) return { absent: `no ${BEDROCK.file} of bedrock ${BEDROCK.version}${file ? ` at ${file}` : ''}: fetch ${BEDROCK.url} there, or name it with SALTYDB_BEDROCK (tools/clients/README.md)` };
      return { command: process.execPath, args: [join(here, 'bedrock', 'run.mjs'), file] };
    },
  },
};

/// Why a program cannot be run with these arguments (its last line), or
/// nothing when it can.
function runs(program, args) {
  const r = spawnSync(program, args, { encoding: 'utf8', timeout: 60000, stdio: ['ignore', 'pipe', 'pipe'] });
  if (r.status === 0) return undefined;
  if (r.error) return r.error.code === 'ENOENT' ? 'no such program' : String(r.error.message);
  return (r.stderr || r.stdout || `exit status ${r.status}`).trim().split('\n').pop().slice(0, 160);
}

/// The command line as options. Unknown options and clients are refused:
/// a misspelt `--require` must not pass as "nothing required".
export function options(argv, env = {}) {
  const o = { bin: env.SALTYDB_BIN, build: false, tools: env.SALTYDB_CLIENT_TOOLS, python: env.SALTYDB_CLIENT_PYTHON, bedrock: env.SALTYDB_BEDROCK, only: [], require: [], record: undefined, keep: false };
  const client = (name, flag) => {
    if (!Object.hasOwn(CLIENTS, name ?? '')) throw new Error(`${flag} ${name ?? ''}: no such client (there ${Object.keys(CLIENTS).length === 1 ? 'is' : 'are'}: ${Object.keys(CLIENTS).join(', ')})`);
    return name;
  };
  for (let i = 0; i < argv.length; i++) {
    const [flag, value] = [argv[i], argv[i + 1]];
    const taken = () => {
      if (value === undefined || value.startsWith('--')) throw new Error(`${flag} takes a value`);
      i++;
      return value;
    };
    switch (flag) {
      case '--bin': o.bin = taken(); break;
      case '--tools': o.tools = taken(); break;
      case '--python': o.python = taken(); break;
      case '--record': o.record = taken(); break;
      case '--only': o.only.push(client(taken(), flag)); break;
      case '--require': o.require.push(client(taken(), flag)); break;
      case '--build': o.build = true; break;
      case '--keep': o.keep = true; break;
      default: throw new Error(`${flag}: no such option`);
    }
  }
  return o;
}

/// The server binary to run: the one named, or the newest of the
/// repository's release and debug builds. `{ path }` or `{ missing: <why> }`.
export function binary(named, { root = REPOSITORY, platform = process.platform, modified = modifiedAt } = {}) {
  if (named) return modified(named) === undefined ? { missing: `${named}: no such file` } : { path: named };
  const name = platform === 'win32' ? 'saltydb.exe' : 'saltydb';
  const built = ['release', 'debug']
    .map((profile) => join(root, 'target', profile, name))
    .map((path) => ({ path, at: modified(path) }))
    .filter((b) => b.at !== undefined)
    .sort((a, b) => b.at - a.at);
  return built.length ? { path: built[0].path } : { missing: `no server binary under ${join(root, 'target')}: build one (cargo build --release -p saltydb-server, or --build), or name one with --bin or SALTYDB_BIN` };
}

function modifiedAt(path) {
  try {
    return statSync(path).mtimeMs;
  } catch {
    return undefined;
  }
}

/// The Python of the tools folder's venv, where there is one.
export function venvPython(tools, { platform = process.platform, exists = existsSync } = {}) {
  if (!tools) return undefined;
  const path = platform === 'win32' ? join(tools, 'venv', 'Scripts', 'python.exe') : join(tools, 'venv', 'bin', 'python');
  return exists(path) ? path : undefined;
}

/// The tools folder when none is named: `saltydb-client-tools` beside the
/// repository (beside the main checkout when this is a worktree of it).
export function toolsFolder(named, { root = REPOSITORY, exists = existsSync } = {}) {
  if (named) return named;
  const beside = [resolve(root, '..', 'saltydb-client-tools'), resolve(root, '..', '..', '..', '..', 'saltydb-client-tools')];
  return beside.find((folder) => exists(folder));
}

/// The configuration the server is started with.
export function configuration({ port, folder, password }) {
  return {
    Server: { BindAddress: '127.0.0.1', Port: port, ReferenceClients: true },
    Logging: { Directory: join(folder, 'logs'), Level: 'info', Console: false },
    Databases: [
      {
        Name: DATABASE,
        Storage: { DataDirectory: join(folder, 'data') },
        Security: { Mode: 'Basic', AdminUser: 'Admin', AdminPassword: password },
      },
    ],
  };
}

/// What the suites are told of the server, in their environment.
/// (`listens`: the port the server itself listens on, where the suites reach
/// it through the recording proxy's.)
export function environment({ port, password, listens = port, base = process.env }) {
  return {
    ...base,
    SALTYDB_CLIENT_ADDRESS: '127.0.0.1',
    SALTYDB_CLIENT_PORT: String(port),
    SALTYDB_CLIENT_SERVER_PORT: String(listens),
    SALTYDB_CLIENT_BASE_URL: `http://127.0.0.1:${port}/api/v1`,
    SALTYDB_CLIENT_USER: 'Admin',
    SALTYDB_CLIENT_PASSWORD: password,
    SALTYDB_CLIENT_DATABASE: DATABASE,
    SALTYDB_CLIENT_CUBE: MODEL.cube,
    SALTYDB_CLIENT_DIMENSIONS: MODEL.dimensions.map((d) => d.name).join(','),
  };
}

/// The requests that put [`MODEL`] into a database.
export function seed(model = MODEL) {
  const requests = [];
  for (const d of model.dimensions) {
    const elements = d.elements.map((Name) => ({ Name, Type: 'Numeric' }));
    const edges = [];
    if (d.total) {
      elements.push({ Name: d.total, Type: 'Consolidated' });
      for (const e of d.elements) edges.push({ ParentName: d.total, ComponentName: e, Weight: 1 });
    }
    requests.push({ method: 'POST', path: 'Dimensions', body: { Name: d.name, Hierarchies: [{ Name: d.name, Elements: elements, Edges: edges }] } });
  }
  requests.push({ method: 'POST', path: 'Cubes', body: { Name: model.cube, 'Dimensions@odata.bind': model.dimensions.map((d) => `Dimensions('${d.name}')`) } });
  requests.push({
    method: 'POST',
    path: `Cubes('${model.cube}')/tm1.Update`,
    body: model.cells.map(([names, Value]) => ({
      Cells: [{ 'Tuple@odata.bind': names.map((n, i) => `Dimensions('${model.dimensions[i].name}')/Hierarchies('${model.dimensions[i].name}')/Elements('${n}')`) }],
      Value,
    })),
  });
  return requests;
}

/// The outcome of a run: the lines to print and the exit status. `results`
/// has, for each client asked for, `{ passed }`, `{ failed: <why> }` or
/// `{ absent: <why> }`.
export function outcome(results, required = []) {
  const lines = [];
  let [ran, failed] = [0, false];
  for (const [name, r] of Object.entries(results)) {
    if (r.absent !== undefined) {
      const must = required.includes(name);
      failed ||= must;
      lines.push(`${name}: NOT RUN: ${r.absent}${must ? ' (required: FAILED)' : ''}`);
    } else if (r.failed !== undefined) {
      ran++;
      failed = true;
      lines.push(`${name}: FAILED: ${r.failed}`);
    } else {
      ran++;
      lines.push(`${name}: passed`);
    }
  }
  const status = failed ? 1 : ran === 0 ? NOTHING_RAN : 0;
  lines.push(status === 0 ? 'PASSED' : status === 1 ? 'FAILED' : `NOTHING RAN (exit status ${NOTHING_RAN})`);
  return { lines, status };
}

/// The arguments a suite is run with: pytest keeps its temporary folders
/// (three runs of them, in the system's) unless told where, so it is told
/// the run's own folder, which is removed with what a suite wrote there.
export function suiteArgs(name, program, folder) {
  return program.pytest ? [...program.args, '--basetemp', join(folder, `pytest-${name}`)] : program.args;
}

/// The signals that ask the driver to end (Ctrl+C, a cancelled job, a closed
/// console). `interrupted` resolves with the name of the first that comes;
/// `done()` stops listening.
export function interruption(proc = process) {
  const signals = ['SIGINT', 'SIGTERM', 'SIGHUP', 'SIGBREAK'];
  let came;
  const interrupted = new Promise((r) => { came = r; });
  const listeners = signals.map((s) => [s, () => came(s)]);
  for (const [s, l] of listeners) proc.on(s, l);
  return { interrupted, done: () => { for (const [s, l] of listeners) proc.removeListener(s, l); } };
}

/// A port of this machine nothing listens on at the moment.
function freePort() {
  return new Promise((done, failed) => {
    const s = net.createServer();
    s.once('error', failed);
    s.listen(0, '127.0.0.1', () => {
      const { port } = s.address();
      s.close(() => done(port));
    });
  });
}

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

async function main() {
  let o;
  try {
    o = options(process.argv.slice(2), process.env);
  } catch (e) {
    console.error(`${e.message}\nusage: node tools/clients/run.mjs [--bin <saltydb>] [--build] [--tools <folder>] [--python <python>] [--only <client>]... [--require <client>]... [--record <file.jsonl>] [--keep]`);
    return 1;
  }
  const names = o.only.length ? o.only : Object.keys(CLIENTS);
  const tools = toolsFolder(o.tools);
  const python = o.python ?? venvPython(tools);
  // What is on this machine is found first: a server is started only when
  // there is a suite to run against it.
  const results = {};
  const programs = {};
  for (const name of names) {
    const p = CLIENTS[name].program({ python, tools, bedrock: o.bedrock });
    if (p.absent !== undefined) results[name] = { absent: p.absent };
    else programs[name] = p;
  }
  if (Object.keys(programs).length === 0) return finish(results, o);

  if (o.build) {
    // (SALTYDB_CARGO_FLAGS: further arguments, such as --offline.)
    const extra = (process.env.SALTYDB_CARGO_FLAGS ?? '').split(' ').filter(Boolean);
    console.log('building the server (release)');
    const built = spawnSync('cargo', ['build', '--locked', '--release', '-p', 'saltydb-server', ...extra], { cwd: REPOSITORY, stdio: 'inherit' });
    if (built.status !== 0) {
      console.log('FAILED: the server did not build');
      return 1;
    }
  }
  const bin = binary(o.bin);
  if (bin.missing) {
    console.log(`FAILED: ${bin.missing}`);
    return 1;
  }

  const folder = mkdtempSync(join(tmpdir(), 'saltydb-clients-'));
  const port = await freePort();
  // (Made for the run; it is never printed.)
  const password = randomBytes(18).toString('base64url');
  const file = join(folder, 'saltydb.json');
  writeFileSync(file, JSON.stringify(configuration({ port, folder, password }), null, 2));
  console.log(`server: ${bin.path} on 127.0.0.1:${port}, database ${DATABASE}, data in ${folder}`);
  const server = spawn(bin.path, ['--config', file], { stdio: ['ignore', 'pipe', 'pipe'], windowsHide: true });
  let said = '';
  for (const stream of [server.stdout, server.stderr]) stream.on('data', (c) => { said = (said + c).slice(-4000); });
  let exited;
  server.once('exit', (code, signal) => { exited = code ?? signal; });
  server.once('error', (e) => { exited = e.message; });

  let proxy;
  // (From here on there is something to stop and to remove.)
  const asked = interruption();
  let interruptedBy;
  asked.interrupted.then((signal) => { interruptedBy = signal; });
  try {
    const authorization = `Basic ${Buffer.from(`Admin:${password}`).toString('base64')}`;
    const api = `http://127.0.0.1:${port}/api/v1`;
    const call = (method, path, body) => fetch(`${api}/${path}`, {
      method,
      headers: { authorization, 'content-type': 'application/json' },
      body: body === undefined ? undefined : JSON.stringify(body),
      signal: AbortSignal.timeout(30000),
    });
    // Until it answers (60 s), or has ended.
    const until = Date.now() + 60000;
    for (;;) {
      if (exited !== undefined) throw new Error(`the server ended at once (${exited}): ${said.trim().split('\n').slice(-3).join(' | ')}`);
      const up = await call('GET', 'Configuration').then((r) => r.status === 200 && r.json(), () => false);
      if (up) {
        console.log(`server: answers as ProductVersion ${up.ProductVersion} (SalTyDB ${up.SalTyDBVersion})`);
        break;
      }
      if (Date.now() > until) throw new Error('the server did not answer within 60 s');
      await sleep(200);
    }
    for (const r of seed()) {
      const a = await call(r.method, r.path, r.body);
      if (a.status >= 300) throw new Error(`the model was not made: ${r.method} ${r.path} was answered ${a.status}: ${(await a.text()).slice(0, 300)}`);
    }
    let clientPort = port;
    if (o.record) {
      proxy = await record({ to: `http://127.0.0.1:${port}`, write: toFile(o.record) });
      clientPort = proxy.port;
      console.log(`recording the clients' requests to ${o.record} (through 127.0.0.1:${clientPort})`);
    }
    const env = environment({ port: clientPort, password, listens: port });
    // (Where a suite says that a scenario begins, for the recording to be cut by.)
    if (proxy) env.SALTYDB_CLIENT_MARK = `http://127.0.0.1:${clientPort}${MARK}`;
    for (const [name, p] of Object.entries(programs)) {
      if (interruptedBy) {
        results[name] = { failed: `not run: interrupted (${interruptedBy})` };
        continue;
      }
      console.log(`\n== ${name}: ${CLIENTS[name].title}`);
      const done = await new Promise((resolved) => {
        const child = spawn(p.command, suiteArgs(name, p, folder), { env, cwd: folder, stdio: 'inherit', windowsHide: true });
        child.once('error', (e) => resolved({ failed: e.message }));
        child.once('exit', (code, signal) => resolved(code === 0 ? { passed: true } : { failed: `exit status ${code ?? signal}` }));
        // (Only the suite started above, by its handle.)
        asked.interrupted.then(() => child.kill());
      });
      // (Any status but 0 is a failure: pytest's 5, "no test found", too.)
      results[name] = interruptedBy ? { failed: `interrupted (${interruptedBy})` } : exited !== undefined ? { failed: `the server ended during the suite (${exited})` } : done;
    }
  } catch (e) {
    console.log(`FAILED: ${e.message}`);
    for (const name of Object.keys(programs)) results[name] ??= { failed: 'the server was not ready' };
  } finally {
    asked.done();
    if (proxy) await proxy.close();
    // Only the process started above, by the handle it was started with.
    if (exited === undefined) {
      const gone = new Promise((r) => server.once('exit', r));
      server.kill();
      await Promise.race([gone, sleep(10000)]);
    }
    if (o.keep) console.log(`kept: ${folder}`);
    else {
      for (let i = 0; i < 20; i++) {
        try {
          rmSync(folder, { recursive: true, force: true });
          break;
        } catch {
          await sleep(250);
        }
      }
      if (existsSync(folder)) console.log(`not removed (still in use): ${folder}`);
    }
  }
  return finish(results, o);
}

function finish(results, o) {
  const { lines, status } = outcome(results, o.require);
  console.log(`\n${lines.join('\n')}`);
  return status;
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  process.exitCode = await main();
}
