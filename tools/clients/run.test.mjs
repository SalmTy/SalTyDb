// The driver's logic, without a client and without a server:
//   node --test tools/clients/run.test.mjs
import assert from 'node:assert/strict';
import http from 'node:http';
import { join } from 'node:path';
import { test } from 'node:test';
import { createHash } from 'node:crypto';
import { causes, posted, processes } from './bedrock/run.mjs';
import { asking, given, MARK, record, recorded, redact } from './record.mjs';
import { EventEmitter } from 'node:events';
import { binary, CLIENTS, configuration, DATABASE, environment, interruption, MODEL, NOTHING_RAN, options, outcome, seed, suiteArgs, toolsFolder, venvPython } from './run.mjs';

test('a client that is absent is not run, and that is a failure only when it is required', () => {
  const absent = { tm1py: { absent: 'no Python' } };
  const skipped = outcome(absent);
  assert.equal(skipped.status, NOTHING_RAN);
  assert.equal(skipped.status, 77);
  assert.match(skipped.lines[0], /^tm1py: NOT RUN: no Python$/);
  const required = outcome(absent, ['tm1py']);
  assert.equal(required.status, 1);
  assert.match(required.lines[0], /NOT RUN: no Python \(required: FAILED\)/);
});

test('the exit status: 0 all that ran passed, 1 one failed, 77 nothing ran', () => {
  assert.equal(outcome({ a: { passed: true } }).status, 0);
  assert.equal(outcome({ a: { passed: true }, b: { absent: 'not here' } }).status, 0);
  assert.equal(outcome({ a: { passed: true }, b: { absent: 'not here' } }, ['b']).status, 1);
  assert.equal(outcome({ a: { passed: true }, b: { failed: 'exit status 1' } }).status, 1);
  assert.equal(outcome({ a: { failed: 'exit status 5' } }).status, 1);
  assert.equal(outcome({}).status, 77);
  assert.deepEqual(outcome({ a: { passed: true }, b: { failed: 'exit status 1' } }).lines, ['a: passed', 'b: FAILED: exit status 1', 'FAILED']);
  assert.equal(outcome({ a: { passed: true } }).lines.at(-1), 'PASSED');
});

test('options: unknown options and clients are refused', () => {
  const o = options(['--bin', 'x/saltydb', '--require', 'tm1py', '--only', 'tm1py', '--record', 'r.jsonl', '--keep', '--build']);
  assert.deepEqual(o, { bin: 'x/saltydb', build: true, tools: undefined, python: undefined, bedrock: undefined, only: ['tm1py'], require: ['tm1py'], record: 'r.jsonl', keep: true });
  assert.throws(() => options(['--require', 'tm1pi']), /no such client/);
  assert.throws(() => options(['--only']), /takes a value/);
  assert.throws(() => options(['--requires', 'tm1py']), /no such option/);
  assert.throws(() => options(['--bin']), /takes a value/);
  assert.throws(() => options(['--bin', '--keep']), /takes a value/);
});

test('RushTI and bedrock: not on this machine is said, and what is run when they are', () => {
  assert.match(CLIENTS.rushti.program({ python: undefined }).absent, /no Python/);
  assert.match(CLIENTS.rushti.program({ python: 'py', probe: () => 'ModuleNotFoundError' }).absent, /cannot import rushti/);
  assert.equal(CLIENTS.rushti.program({ python: 'py', probe: () => undefined }).command, 'py');
  // bedrock: its file in the tools folder, or the one named; never one that is not there.
  assert.match(CLIENTS.bedrock.program({ tools: undefined }).absent, /no processes-all\.json of bedrock/);
  assert.match(CLIENTS.bedrock.program({ tools: 't', exists: () => false }).absent, /fetch https:.*processes-all\.json there/);
  const there = CLIENTS.bedrock.program({ tools: 't', exists: () => true });
  assert.deepEqual([there.command, there.args[1]], [process.execPath, join('t', 'bedrock-4.1.4', 'processes-all.json')]);
  assert.equal(CLIENTS.bedrock.program({ tools: 't', bedrock: 'named.json', exists: () => true }).args[1], 'named.json');
  assert.equal(options([], { SALTYDB_BEDROCK: 'b.json' }).bedrock, 'b.json');
});

test('bedrock: a file that is not the recorded one is not used', () => {
  const bytes = Buffer.from(JSON.stringify({ value: [{ Name: 'a', HasSecurityAccess: false, '@odata.etag': 'x', PrologProcedure: 'p' }] }));
  assert.match(processes(bytes).refused, /SHA-256/);
  const asset = { sha256: createHash('sha256').update(bytes).digest('hex'), processes: 1, version: 'v' };
  assert.deepEqual(processes(bytes, asset).list.map(posted), [{ Name: 'a', PrologProcedure: 'p' }]);
  assert.match(processes(bytes, { ...asset, processes: 2 }).refused, /holds 1 processes/);
  // Causes are counted without the names in them.
  assert.deepEqual(causes([{ name: 'a', message: "no 'X' at 3" }, { name: 'b', message: "no 'Y' at 14" }, { name: 'c', message: 'other' }]), [["no <name> at N", ['a', 'b']], ['other', ['c']]]);
});

test('options: the environment names the binary, the tools folder and the Python; the command line wins', () => {
  const env = { SALTYDB_BIN: 'b', SALTYDB_CLIENT_TOOLS: 't', SALTYDB_CLIENT_PYTHON: 'p' };
  const o = options([], env);
  assert.deepEqual([o.bin, o.tools, o.python], ['b', 't', 'p']);
  assert.deepEqual(options(['--tools', 'other'], env).tools, 'other');
});

test('the binary: the one named, else the newest build of the repository', () => {
  const at = (times) => (path) => times[path.replaceAll('\\', '/')];
  assert.deepEqual(binary('named', { modified: at({ named: 1 }) }), { path: 'named' });
  assert.match(binary('named', { modified: at({}) }).missing, /named: no such file/);
  const root = 'r';
  const both = { 'r/target/release/saltydb': 5, 'r/target/debug/saltydb': 9 };
  assert.equal(binary(undefined, { root, platform: 'linux', modified: at(both) }).path, join('r', 'target', 'debug', 'saltydb'));
  assert.equal(binary(undefined, { root, platform: 'linux', modified: at({ ...both, 'r/target/release/saltydb': 10 }) }).path, join('r', 'target', 'release', 'saltydb'));
  assert.equal(binary(undefined, { root, platform: 'win32', modified: at({ 'r/target/release/saltydb.exe': 1 }) }).path, join('r', 'target', 'release', 'saltydb.exe'));
  assert.match(binary(undefined, { root, platform: 'linux', modified: at({}) }).missing, /no server binary/);
});

test('the Python is the venv of the tools folder, where there is one', () => {
  const all = () => true;
  assert.equal(venvPython('t', { platform: 'win32', exists: all }), join('t', 'venv', 'Scripts', 'python.exe'));
  assert.equal(venvPython('t', { platform: 'linux', exists: all }), join('t', 'venv', 'bin', 'python'));
  assert.equal(venvPython('t', { platform: 'linux', exists: () => false }), undefined);
  assert.equal(venvPython(undefined), undefined);
  assert.equal(toolsFolder('named', { exists: () => false }), 'named');
  assert.equal(toolsFolder(undefined, { root: 'r', exists: () => false }), undefined);
  assert.match(toolsFolder(undefined, { root: join('a', 'repo'), exists: () => true }), /saltydb-client-tools$/);
});

test('a client is absent when there is no Python, or the Python cannot import it', () => {
  assert.match(CLIENTS.tm1py.program({ python: undefined }).absent, /no Python/);
  const asked = [];
  const absent = CLIENTS.tm1py.program({ python: 'py', probe: (program, args) => (asked.push([program, ...args]), 'ModuleNotFoundError') });
  assert.match(absent.absent, /cannot import TM1py and pytest \(ModuleNotFoundError\)/);
  assert.deepEqual(asked, [['py', '-I', '-c', 'import TM1py, pytest']]);
  const present = CLIENTS.tm1py.program({ python: 'py', probe: () => undefined });
  assert.equal(present.command, 'py');
  assert.deepEqual(present.args.slice(0, 4), ['-I', '-B', '-m', 'pytest']);
});

test('a pytest suite keeps its temporary files in the folder of the run, which is removed', () => {
  // (pytest's own choice is the system's temporary folder, kept for three
  // runs: a configuration a suite wrote for its client, with the run's
  // password, stayed there.)
  const python = { command: 'python', args: ['-m', 'pytest', 'suite'], pytest: true };
  assert.deepEqual(suiteArgs('rushti', python, join('tmp', 'run')), ['-m', 'pytest', 'suite', '--basetemp', join('tmp', 'run', 'pytest-rushti')]);
  assert.deepEqual(python.args, ['-m', 'pytest', 'suite']);
  assert.deepEqual(suiteArgs('bedrock', { command: 'node', args: ['run.mjs', 'file'] }, 'run'), ['run.mjs', 'file']);
  // Both suites of pytest are told so, and the one that is no pytest is not.
  const found = { python: 'python', probe: () => undefined, tools: 'tools', exists: () => true };
  assert.equal(CLIENTS.tm1py.program(found).pytest, true);
  assert.equal(CLIENTS.rushti.program(found).pytest, true);
  assert.equal(CLIENTS.bedrock.program(found).pytest, undefined);
});

test('the driver is told when it is asked to end, by the first signal that comes, and stops listening when done', async () => {
  const proc = new EventEmitter();
  const asked = interruption(proc);
  for (const s of ['SIGINT', 'SIGTERM', 'SIGHUP', 'SIGBREAK']) assert.equal(proc.listenerCount(s), 1, s);
  let came;
  asked.interrupted.then((s) => { came = s; });
  await new Promise((r) => setImmediate(r));
  assert.equal(came, undefined);
  proc.emit('SIGTERM');
  proc.emit('SIGINT');
  assert.equal(await asked.interrupted, 'SIGTERM');
  asked.done();
  for (const s of ['SIGINT', 'SIGTERM', 'SIGHUP', 'SIGBREAK']) assert.equal(proc.listenerCount(s), 0, s);
});

test('the server is configured for these clients, on this machine only, with one database that asks for a password', () => {
  const c = configuration({ port: 4321, folder: 'f', password: 'made-for-the-run' });
  assert.deepEqual(c.Server, { BindAddress: '127.0.0.1', Port: 4321, ReferenceClients: true });
  assert.equal(c.Databases.length, 1);
  assert.equal(c.Databases[0].Name, DATABASE);
  assert.deepEqual(c.Databases[0].Security, { Mode: 'Basic', AdminUser: 'Admin', AdminPassword: 'made-for-the-run' });
  assert.equal(c.Databases[0].Storage.DataDirectory, join('f', 'data'));
  assert.equal(c.Logging.Directory, join('f', 'logs'));
});

test('the suites are told where the server is, and nothing of the caller is lost', () => {
  const e = environment({ port: 9, password: 'pw', base: { PATH: 'kept' } });
  assert.equal(e.PATH, 'kept');
  assert.equal(e.SALTYDB_CLIENT_BASE_URL, 'http://127.0.0.1:9/api/v1');
  assert.deepEqual([e.SALTYDB_CLIENT_ADDRESS, e.SALTYDB_CLIENT_PORT, e.SALTYDB_CLIENT_USER, e.SALTYDB_CLIENT_PASSWORD], ['127.0.0.1', '9', 'Admin', 'pw']);
  assert.deepEqual([e.SALTYDB_CLIENT_DATABASE, e.SALTYDB_CLIENT_CUBE, e.SALTYDB_CLIENT_DIMENSIONS], [DATABASE, MODEL.cube, 'Quindle,Vexmoor']);
  // Through the recording proxy the suites reach another port than the server says it listens on.
  assert.equal(e.SALTYDB_CLIENT_SERVER_PORT, '9');
  assert.equal(environment({ port: 9, listens: 7, password: 'pw', base: {} }).SALTYDB_CLIENT_SERVER_PORT, '7');
});

test('the model: its dimensions, then the cube over them, then its cells', () => {
  const requests = seed();
  assert.deepEqual(requests.map((r) => `${r.method} ${r.path}`), ['POST Dimensions', 'POST Dimensions', 'POST Cubes', "POST Cubes('Plimth')/tm1.Update"]);
  const first = requests[0].body.Hierarchies[0];
  assert.deepEqual(first.Elements.at(-1), { Name: 'All Quindles', Type: 'Consolidated' });
  assert.equal(first.Edges.length, 2);
  assert.deepEqual(requests[1].body.Hierarchies[0].Edges, []);
  assert.deepEqual(requests[2].body['Dimensions@odata.bind'], ["Dimensions('Quindle')", "Dimensions('Vexmoor')"]);
  assert.equal(requests[3].body.length, MODEL.cells.length);
  assert.equal(requests[3].body[0].Cells[0]['Tuple@odata.bind'][1], "Dimensions('Vexmoor')/Hierarchies('Vexmoor')/Elements('Vexcount')");
});

test('a recording holds no credential', () => {
  assert.equal(redact('Authorization', 'Basic QWRtaW46c2VjcmV0'), 'Basic (set)');
  assert.equal(redact('cookie', 'A=1; B=two'), 'A=(set); B=(set)');
  assert.equal(redact('Set-Cookie', 'S=abc.def; Path=/; HttpOnly'), 'S=(set); Path=/; HttpOnly');
  assert.deepEqual(redact('set-cookie', ['S=1; Path=/', 'T=2']), ['S=(set); Path=/', 'T=(set)']);
  assert.equal(redact('accept', 'application/json'), 'application/json');
  assert.deepEqual(recorded(Buffer.from('{"a":1}')), { body: '{"a":1}' });
  assert.deepEqual(recorded(Buffer.from([0xff, 0xfe, 0x00])), { bodyBase64: '//4A' });
  assert.deepEqual(recorded(Buffer.alloc(0)), {});
});

test('the proxy passes a request on as it came and its answer back, and writes both down', async () => {
  // (A stand-in for the server: it answers with what it was sent.)
  const seen = [];
  const upstream = http.createServer((req, res) => {
    const chunks = [];
    req.on('data', (c) => chunks.push(c));
    req.on('end', () => {
      seen.push({ method: req.method, url: req.url, headers: req.headers, body: Buffer.concat(chunks).toString() });
      res.writeHead(201, { 'content-type': 'application/json', 'set-cookie': 'Sess=token-value; Path=/' });
      res.end(JSON.stringify({ got: Buffer.concat(chunks).toString() }));
    });
  });
  await new Promise((r) => upstream.listen(0, '127.0.0.1', r));
  const written = [];
  const proxy = await record({ to: `http://127.0.0.1:${upstream.address().port}`, write: (e) => written.push(e) });
  try {
    const answer = await fetch(`http://127.0.0.1:${proxy.port}/api/v1/Cubes?$select=Name&$top=2`, {
      method: 'POST',
      headers: { authorization: 'Basic c2VjcmV0', 'content-type': 'application/json', 'accept-encoding': 'gzip' },
      body: '{"Name":"x"}',
    });
    assert.equal(answer.status, 201);
    assert.deepEqual(await answer.json(), { got: '{"Name":"x"}' });
    assert.equal(answer.headers.get('set-cookie'), 'Sess=token-value; Path=/');
    // The server was sent the request as it was, credentials too, but for the encoding asked for.
    assert.equal(seen.length, 1);
    assert.deepEqual([seen[0].method, seen[0].url, seen[0].body], ['POST', '/api/v1/Cubes?$select=Name&$top=2', '{"Name":"x"}']);
    assert.equal(seen[0].headers.authorization, 'Basic c2VjcmV0');
    assert.equal(seen[0].headers['accept-encoding'], undefined);
    // The record has both sides and no credential.
    assert.equal(written.length, 1);
    const e = written[0];
    assert.deepEqual([e.n, e.method, e.path, e.status, e.body], [1, 'POST', '/api/v1/Cubes?$select=Name&$top=2', 201, '{"Name":"x"}']);
    assert.equal(e.headers.authorization, 'Basic (set)');
    assert.equal(e.sessionSet.length, 12);
    assert.equal(e.headers['accept-encoding'], 'gzip');
    assert.deepEqual(e.answerHeaders['set-cookie'], ['Sess=(set); Path=/']);
    assert.deepEqual(e.answer, { body: '{"got":"{\\"Name\\":\\"x\\"}"}' });
    assert.ok(!JSON.stringify(written).includes('c2VjcmV0') && !JSON.stringify(written).includes('token-value'));
  } finally {
    await proxy.close();
    await new Promise((r) => upstream.close(r));
  }
});

test('a recording says who asked without what signs him in', () => {
  const basic = `Basic ${Buffer.from('Wilm:pass:word').toString('base64')}`;
  assert.deepEqual(asking({ authorization: basic }), { user: 'Wilm' });
  assert.deepEqual(asking({ authorization: 'Bearer abc' }), {});
  const one = asking({ cookie: 'Sess=token-one' });
  const two = asking({ cookie: 'Sess=token-two' });
  assert.match(one.session, /^[0-9a-f]{12}$/);
  assert.notEqual(one.session, two.session);
  // The session an answer gives is the one a later request sends.
  assert.deepEqual(given({ 'set-cookie': ['Sess=token-one; Path=/; HttpOnly'] }), { sessionSet: one.session });
  assert.deepEqual(given({}), {});
  assert.ok(!JSON.stringify([asking({ authorization: basic, cookie: 'Sess=token-one' })]).includes('pass'));
});

test('a mark is written into the recording and not passed on', async () => {
  let asked = 0;
  const upstream = http.createServer((req, res) => {
    asked++;
    res.writeHead(200);
    res.end();
  });
  await new Promise((r) => upstream.listen(0, '127.0.0.1', r));
  const written = [];
  const proxy = await record({ to: `http://127.0.0.1:${upstream.address().port}`, write: (e) => written.push(e) });
  try {
    const answer = await fetch(`http://127.0.0.1:${proxy.port}${MARK}`, { method: 'POST', body: 'a scenario' });
    assert.equal(answer.status, 204);
    assert.equal(asked, 0);
    assert.deepEqual(written, [{ mark: 'a scenario' }]);
  } finally {
    await proxy.close();
    await new Promise((r) => upstream.close(r));
  }
});

test('the proxy says so when the server does not answer', async () => {
  const gone = http.createServer();
  await new Promise((r) => gone.listen(0, '127.0.0.1', r));
  const { port } = gone.address();
  await new Promise((r) => gone.close(r));
  const written = [];
  const proxy = await record({ to: `http://127.0.0.1:${port}`, write: (e) => written.push(e) });
  try {
    const answer = await fetch(`http://127.0.0.1:${proxy.port}/api/v1/Cubes`);
    assert.equal(answer.status, 502);
    assert.equal(written[0].status, 502);
    assert.ok(written[0].failed);
  } finally {
    await proxy.close();
  }
  assert.throws(() => record({ to: 'https://127.0.0.1:1', write: () => {} }), /plain http/);
});
