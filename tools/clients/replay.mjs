// Turns two recordings of a client's suite (made by `run.mjs --record`) into
// replay scenarios of the server's own test suite
// (crates/saltydb-server/tests/blackbox): the requests the client sent, in
// the order it sent them, each with the answer it was given, so that every
// `cargo test` holds the server to what the client was answered, with no
// client present.
//
//   node tools/clients/replay.mjs <first.jsonl> <second.jsonl> --out <folder> --from <number>
//                                 [--prefix scripting] [--only <group>]... [--summary <file.json>]
//                                 [--whole <name> --open] [--what "..."] [--leave <regex>]...
//
// `--whole <name>`: the recording has no marks (a program walked by hand) and
// is one scenario of that name; the same file is then given twice, and a
// value is taken for the server's own where an earlier answer gave it as an
// `ID`. `--open`: the recorded server asked for no sign-in. `--leave`: requests
// whose path matches are left out and listed (what the server did not answer
// and the owner has to decide on).
//
// Two recordings of the same suite are needed: what differs between them
// (an identifier the server made, a time, a number of a thread) is not part
// of the contract. Where a later request uses such a value, the scenario
// captures it from the answer it came in; elsewhere it is expected as
// `"$any"`. A scenario of the suite whose two runs did not send the same
// requests is left out and listed.
//
// What is kept. A request's shape is its method, its path with the names
// taken out, its query options, the names of its body's properties (with
// the text of an MDX statement, a process's code and a cube's rules, names
// taken out) and its status. A scenario of the suite that sends no shape
// not seen before, and changes nothing but what it makes and deletes
// itself, is left out whole. Of the others, every request that is not a GET
// is kept (they make the state the later ones read), every GET of a shape
// not seen before, and the GETs that follow a change, up to the next
// change, each shape once: they are what the client read back of what it
// wrote, and without them a change is held to its status alone (a handler
// that kept the first of three elements passed). What is written:
// method, path, the headers a server reads (`Accept`, `Content-Type`,
// `Prefer`, the session's context), the body, the status and the answer's
// body. The name of the client program is taken out of every text.
//
// The recordings hold no credential (record.mjs): a sign-in is replayed with
// the scenario's own administrator password, another user's with the
// password the recorded requests gave him.
import { mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { DATABASE, seed } from './run.mjs';

/// The administrator's password in a replay scenario (the recorded one is
/// not known, and need not be).
export const PASSWORD = 'replay-of-a-client';

/// The request headers a scenario keeps (as the scenario runner writes them).
const HEADERS = { accept: 'Accept', 'content-type': 'Content-Type', prefer: 'Prefer', 'tm1-sessioncontext': 'TM1-SessionContext', 'tm1-impersonate': 'TM1-Impersonate', 'tm1-sandbox': 'TM1-Sandbox', 'if-match': 'If-Match', 'if-none-match': 'If-None-Match' };

/// What a replay cannot hold a server inside a test to, because it is of
/// the recorded server's surroundings and not of the request: `leave` (the
/// step is left out), `status` (only the status is expected), `names`
/// (the answer's properties are expected, with any values) or `oneNode` (the
/// answer is expected of one node, and only the status of a cluster).
export const SURROUNDINGS = [
  // The event log is the server program's own: a server inside a test has
  // none, so its message log is empty and its loggers cannot be set.
  { method: 'PATCH', path: /^\/api\/v1\/Loggers\(/, how: 'leave' },
  { method: 'GET', path: /^\/api\/v1\/MessageLog(Entries|\(\))/, how: 'status' },
  // The whole configuration is the recorded server's (its folders, its port, its shards).
  { method: 'GET', path: /^\/api\/v1\/(Static|Active)Configuration$/, how: 'names' },
  // How many dimensions a server has in all: with what the suite's earlier files left.
  { method: 'GET', path: /^\/api\/v1\/Dimensions\/\$count$/, how: 'status' },
  // Annotations are listed by their ids, which are drawn by chance.
  { method: 'GET', path: /\/Annotations$/, how: 'status' },
  // The audit log is the node's that made the change: on a cluster another node may have been asked.
  { method: 'GET', path: /^\/api\/v1\/AuditLogEntries$/, how: 'oneNode' },
  // The whole schema: it changes with every property added, and has its own tests.
  { method: 'GET', path: /^\/api\/v1\/\$metadata$/, how: 'status' },
  // The server's own description: its port and its folder.
  { method: 'GET', path: /^\/api\/v1\/(Server|Configuration)$/, how: 'names' },
  // What a program asks when an answer lacked what it looked for (a path it made of nothing).
  { method: 'GET', path: /^\/api\/v1\/undefined$/, how: 'leave' },
];

const names = (v) => (Array.isArray(v) ? '$any' : v && typeof v === 'object' ? Object.fromEntries(Object.entries(v).map(([k, x]) => [k, names(x)])) : '$any');

/// A text without the client program's name.
export function unnamed(text) {
  return text
    .replace(/tm1py/gi, (m) => (m[0] === 'T' ? 'Client' : 'client'))
    .replace(/mdxpy/gi, 'mdx_builder')
    .replace(/"Arc(\/[\d.]+| Server)"/g, '"Tool$1"');
}

/// The lines of a recording as tests: `[{ group, test, entries }]`, in order.
/// A mark is `<file>::<test>`; what comes before the first mark is dropped.
export function tests(text, whole) {
  // (`whole`: a recording without marks, of a program walked by hand, is one scenario.)
  const out = whole ? [{ group: whole, test: whole.replace(/_/g, ' '), entries: [] }] : [];
  for (const line of unnamed(text).split('\n')) {
    if (!line.trim()) continue;
    const e = JSON.parse(line);
    if (e.mark !== undefined) {
      const [file, ...rest] = e.mark.split('::');
      out.push({ group: file.replace(/^test_/, '').replace(/\.py$/, ''), test: rest.join(' ').replace(/^test_/, '').replace(/[_\[\]]+/g, ' ').trim(), entries: [] });
    } else if (out.length) out.at(-1).entries.push(e);
  }
  return out;
}

const decoded = (path) => {
  try {
    return decodeURIComponent(path);
  } catch {
    return path;
  }
};

/// A request's shape: what it asks without the names it asks it of.
export function shape(e) {
  const [path, query = ''] = decoded(e.path).split(/\?(.*)/s);
  const plain = (s) => s.replace(/'(?:[^']|'')*'/g, "'*'").replace(/\b\d+\b/g, 'N');
  const options = query.split('&').filter(Boolean).map(plain).sort().join('&');
  return `${e.method} ${plain(path)}${options ? `?${options}` : ''} -> ${e.status}`;
}

/// A request's shape with what its body is made of: the names of its
/// properties, and the texts that are a request's substance (an MDX
/// statement, a process's code, rules) without the names in them.
export function whole(e) {
  if (e.body === undefined) return shape(e);
  const text = (s) => s.replace(/\[[^\]]*\]/g, '[*]').replace(/'(?:[^']|'')*'/g, "'*'").replace(/"[^"]*"/g, '"*"').replace(/\b\d+(\.\d+)?\b/g, 'N').replace(/\s+/g, ' ');
  const made = (v, key = '') => {
    if (Array.isArray(v)) return `[${[...new Set(v.map((x) => made(x)))].sort().join(',')}]`;
    if (v && typeof v === 'object') return `{${Object.keys(v).sort().map((k) => `${k.replace(/'(?:[^']|'')*'/g, "'*'")}:${made(v[k], k)}`).join(',')}}`;
    if (typeof v === 'string') return /^(MDX|Rules|Expression|\w+Procedure)$/.test(key) ? JSON.stringify(text(v)) : 's';
    return v === null ? 'null' : typeof v === 'number' ? 'n' : String(v);
  };
  let parsed;
  try {
    parsed = JSON.parse(e.body);
  } catch {
    return `${shape(e)} | text`;
  }
  return `${shape(e)} | ${made(parsed)}`;
}

/// Whether a scenario of the suite changes nothing but what it makes and
/// deletes itself: every change is to an object it created (by a POST to a
/// top-level list) and deleted again, or is none (a sign-out, a query and
/// the deleting of its cellset). The run of a process or a chore may change
/// anything.
export function selfContained(entries) {
  const made = new Map(); // `Set('name')` -> deleted?
  const path = (e) => decoded(e.path).split('?')[0].replace(/^\/api\/v1\//, '');
  for (const e of entries) {
    if (e.method === 'GET' || e.status >= 400) continue;
    const p = path(e);
    if (/^ActiveSession\/tm1\.Close$|^ExecuteMDX(SetExpression)?$|\/Views\('(?:[^']|'')*'\)\/tm1\.Execute$|^Cellsets\('[^']*'\)$/.test(p) && (e.method === 'POST' || (e.method === 'DELETE' && p.startsWith('Cellsets')))) continue;
    if (/tm1\.Execute|ExecuteProcess|^Cellsets/.test(p)) return false;
    if (e.method === 'POST' && /^\w+$/.test(p)) {
      let body;
      try {
        body = JSON.parse(e.body ?? '');
      } catch {
        return false;
      }
      for (const o of [body].flat()) {
        if (typeof o?.Name !== 'string') return false;
        made.set(`${p}('${o.Name.replace(/'/g, "''")}')`.toLowerCase(), false);
      }
      continue;
    }
    const root = p.match(/^\w+\('(?:[^']|'')*'\)/)?.[0].toLowerCase();
    if (!root || !made.has(root)) return false;
    if (e.method === 'DELETE' && p.toLowerCase() === root) made.set(root, true);
  }
  return [...made.values()].every(Boolean);
}

/// Whether a request that was answered changed what later requests read:
/// not a GET, not refused, and not one of those that change nothing (a
/// sign-out, a query, the deleting of a cellset).
export function changes(e) {
  if (e.method === 'GET' || e.status >= 400) return false;
  const p = decoded(e.path).split('?')[0].replace(/^\/api\/v1\//, '');
  if (e.method === 'POST' && /^ActiveSession\/tm1\.Close$|^ExecuteMDX(SetExpression)?$|\/Views\('(?:[^']|'')*'\)\/tm1\.Execute$/.test(p)) return false;
  return !(e.method === 'DELETE' && /^Cellsets\('[^']*'\)$/.test(p));
}

/// The names in quotes and the keys in brackets of a request's path.
function literals(path) {
  const d = decoded(path);
  return [...d.matchAll(/'((?:[^']|'')*)'/g)].map((m) => m[1]).concat([...d.matchAll(/\((\d+)\)/g)].map((m) => m[1]));
}

const parsed = new WeakMap();
const json = (recorded) => {
  if (recorded?.body === undefined) return undefined;
  if (!parsed.has(recorded)) {
    let value;
    try {
      value = JSON.parse(recorded.body);
    } catch {
      value = undefined;
    }
    parsed.set(recorded, { value });
  }
  return parsed.get(recorded).value;
};

/// As the scenario runner resolves a `Location` against the request's path.
export function located(requestPath, location) {
  if (location.startsWith('/') || location.includes('://')) return location;
  const parts = requestPath.split('?')[0].split('/');
  parts.pop();
  for (const seg of location.split('/')) {
    if (seg === '..') {
      if (parts.length > 1) parts.pop();
    } else if (seg !== '.') parts.push(seg);
  }
  return parts.join('/');
}

const TIMESTAMP = /^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}(:\d{2}(\.\d+)?)?(Z|[+-]\d{2}:\d{2})$/;

/// An answer's body as it is expected: what differs between the two runs is
/// `"$any"`, a time `"$timestamp"`, an entity tag `"$etag"`.
export function expected(a, b, key = '') {
  if (key === '@odata.etag') return '$etag';
  // (The number of a session, a thread or a log's entry is how many came
  // before it: two runs of a suite count alike, a replay of part of it does not.)
  if (typeof a === 'number' && /^(ID|ThreadID|SessionID|LSN|Shard)$/.test(key)) return '$any';
  // (A cellset's name is drawn by chance.)
  if (key === 'ID' && typeof a === 'string' && /^[A-Za-z0-9_-]{16}$/.test(a)) return '$any';
  if (Array.isArray(a)) return Array.isArray(b) && a.length === b.length ? a.map((x, i) => expected(x, b[i])) : '$any';
  if (a && typeof a === 'object') {
    if (!b || typeof b !== 'object' || Array.isArray(b)) return '$any';
    const [ka, kb] = [Object.keys(a).sort(), Object.keys(b).sort()];
    if (ka.join('\n') !== kb.join('\n')) return '$any';
    return Object.fromEntries(Object.keys(a).map((k) => [k, expected(a[k], b[k], k)]));
  }
  if (a === b) return a;
  return typeof a === 'string' && typeof b === 'string' && TIMESTAMP.test(a) && TIMESTAMP.test(b) ? '$timestamp' : '$any';
}

/// Where in a body a value is, as the runner's capture reads it
/// (`value.0.ID`); nothing when it is not there.
export function whereIs(body, value, path = [], named = /./) {
  if (body === null || body === undefined) return undefined;
  if (typeof body !== 'object') return String(body) === value && path.length && named.test(String(path.at(-1))) ? path.join('.') : undefined;
  for (const [k, v] of Array.isArray(body) ? body.entries() : Object.entries(body)) {
    if (!Array.isArray(body) && (k.includes('.') || /^\d+$/.test(k))) continue;
    const found = whereIs(v, value, [...path, k], named);
    if (found) return found;
  }
  return undefined;
}

const at = (body, path) => path.split('.').reduce((v, k) => (v === null || v === undefined ? undefined : v[k]), body);

/// The steps of one group (a file of the suite): `first` and `second` are
/// its tests in the two recordings. `seen` holds the GET shapes of earlier
/// groups. Returns `{ steps, left: [{ test, why }], shapes: Set }`.
export function scenario(first, second, seen = new Set(), { open = false, leave = [] } = {}) {
  const steps = [];
  const left = [];
  const repeats = []; // the scenarios of the suite that sent nothing new
  const shapes = new Set();
  const sessions = new Map(); // digest -> { label, user }
  const passwords = new Map(); // user -> password, as the requests set it
  const earlier = new Map(); // user -> the password before a request changed it
  let choreMade = false; // whether a request of this group has made a chore or a process
  const captured = []; // { value (first run), name }
  const stepOf = new Map(); // a recorded request -> its step, kept or not
  const place = new Map(); // a step -> where it was in the recording
  let variables = 0;
  const keep = (step) => {
    // (In the recording's order: a step brought back for a capture goes where it was.)
    const [t, i] = place.get(step) ?? [-1, 0];
    let k = steps.length;
    while (k > 0 && place.has(steps[k - 1]) && (place.get(steps[k - 1])[0] > t || (place.get(steps[k - 1])[0] === t && place.get(steps[k - 1])[1] > i))) k--;
    steps.splice(k, 0, step);
  };

  // The seed first, as the driver puts it into the server before the suite.
  for (const r of seed()) {
    steps.push({ name: `model: ${r.method} ${r.path.split('(')[0]}`, session: 'seed', method: r.method, path: `/api/v1/${r.path}`, body: r.body, expect: { status: r.method === 'POST' && !r.path.includes('.') ? 201 : 204 } });
  }
  if (open) for (const s of steps) delete s.session;
  else {
    steps[0].headers = { Authorization: basic('Admin', PASSWORD) };
    // (The driver's requests leave no session behind: neither does the seed.)
    steps.push({ name: 'model: sign out', session: 'seed', method: 'POST', path: '/api/v1/ActiveSession/tm1.Close', expect: { status: 204 } });
  }

  for (const [t, one] of first.entries()) {
    const two = second[t];
    const differs = !two || two.test !== one.test ? 0 : one.entries.findIndex((e, i) => !two.entries[i] || e.method !== two.entries[i].method || shape(e) !== shape(two.entries[i]));
    const same = two && two.test === one.test && two.entries.length === one.entries.length && differs < 0;
    if (!same) {
      // (What a run sent depended on how long something took, or on what
      // another run left: it is no contract. Left out whole.)
      const [a, b] = [one.entries[differs], two?.entries[differs]];
      left.push({ test: one.test, why: !two || two.test !== one.test ? 'not in the second recording' : `the two runs did not send the same requests (${one.entries.length} and ${two.entries.length}; the first that differs: ${a ? shape(a) : 'none'} and ${b ? shape(b) : 'none'})` });
      continue;
    }
    if (one.entries.every((e) => seen.has(whole(e)) || shapes.has(whole(e))) && selfContained(one.entries)) {
      repeats.push(one.test);
      continue;
    }
    const pending = []; // steps of this test not kept so far, for a capture to bring back
    let readBack; // the shapes read since the test's last change; none before its first
    for (const [i, e] of one.entries.entries()) {
      const other = two.entries[i];
      const s = shape(e);
      const all = whole(e);
      // Who asks. (A request that signs in does so whatever cookie it also sends.)
      if (open) (delete e.session), delete e.sessionSet;
      let who = e.session && e.user === undefined ? sessions.get(e.session) : undefined;
      const step = { name: `${one.test}: ${s.replace(/^(\S+) \/api\/v1\//, '$1 ').replace(/ -> \d+$/, '')}`.slice(0, 160), method: e.method, path: e.path };
      stepOf.set(e, step);
      place.set(step, [t, i]);
      if (who) step.session = who.label;
      else if (e.session && e.user === undefined) {
        left.push({ test: one.test, why: `a request in a session no recorded request opened (${s})` });
        continue;
      } else if (e.user !== undefined) {
        const refused = e.status === 401;
        // (The recording holds no password. A sign-in that was refused after
        // the user's password was changed is taken for one with the password
        // of before: with the new one the replay would sign in, and leave a
        // session the recorded run never had.)
        const password = e.user.toLowerCase() === 'admin' ? PASSWORD : ((refused && earlier.get(e.user.toLowerCase())) || passwords.get(e.user.toLowerCase()));
        if (password === undefined && !refused) {
          left.push({ test: one.test, why: `a request of user ${e.user}, whose password no recorded request set` });
          continue;
        }
        step.headers = { Authorization: basic(e.user, refused && e.user.toLowerCase() === 'admin' ? 'not-the-password' : (password ?? 'not-the-password')) };
        if (e.sessionSet) {
          who = { label: `s${sessions.size + 1}`, user: e.user };
          sessions.set(e.sessionSet, who);
          step.session = who.label;
        }
      }
      for (const [name, value] of Object.entries(e.headers ?? {})) {
        if (HEADERS[name]) (step.headers ??= {})[HEADERS[name]] = value;
      }
      if (e.bodyBase64 !== undefined) step.bodyBase64 = e.bodyBase64;
      if (e.body !== undefined) {
        const parsed = json(e);
        step.body = parsed === undefined || typeof parsed !== 'object' || parsed === null ? e.body : parsed;
        // (A password a request sets is the one its user signs in with later.)
        for (const u of [parsed].flat()) {
          const name = u && typeof u === 'object' ? (u.Name ?? decoded(e.path).match(/Users\('((?:[^']|'')*)'\)$/)?.[1]) : undefined;
          if (name && typeof u.Password === 'string' && /\/Users(\(|$)/.test(decoded(e.path).split('?')[0])) {
            const user = String(name).toLowerCase();
            // (A user made, also again under a name: no password of before. A password changed: the one it was.)
            if (e.method === 'POST') earlier.delete(user);
            else if (passwords.has(user) && passwords.get(user) !== u.Password) earlier.set(user, passwords.get(user));
            passwords.set(user, u.Password);
          }
        }
      }
      // Values of the server's making that the request uses: captured where they came.
      if (other) {
        const [mine, theirs] = [literals(e.path), literals(other.path)];
        for (const [k, value] of mine.entries()) {
          // (A number that is the same in both runs may still be a count of the server's: see `expected`.)
          const counted = value === theirs[k];
          if ((value === theirs[k] && !counted) || captured.some((c) => c.literal === value)) continue;
          const source = origin(one.entries, two.entries, i, value, theirs[k], stepOf, counted ? /^(ID|ThreadID|SessionID)$/ : /./);
          if (source) {
            const name = `v${++variables}`;
            (source.step.capture ??= {})[name] = source.capture;
            captured.push({ literal: value, value: source.location ?? value, name, location: source.location !== undefined });
            if (pending.includes(source.step)) {
              pending.splice(pending.indexOf(source.step), 1);
              keep(source.step);
            }
          }
          // (Else it is of the client's own making, a name it draws by chance: sent as it was.)
        }
        // (Longest first: a value that is part of another is not put into it.)
        for (const c of [...captured].sort((x, y) => y.value.length - x.value.length)) {
          if (c.location) step.path = step.path.split(c.value).join(`{{${c.name}}}`);
          else {
            step.path = inPath(step.path, c.value, c.name);
            if (step.body !== undefined) step.body = inBody(step.body, c.value, c.name);
          }
        }
      }
      // What is expected.
      const isJson = (x) => /^application\/json/i.test(x.answerHeaders?.['content-type'] ?? '');
      const mineBody = isJson(e) ? json(e.answer) : undefined;
      step.expect = { status: e.status };
      if (e.sessionSet && e.answerHeaders?.['set-cookie']) step.expect.headers = { 'Set-Cookie': `$starts:${String([e.answerHeaders['set-cookie']].flat()[0]).split('=')[0]}=` };
      if (other && mineBody !== undefined) {
        let body = expected(mineBody, isJson(other) ? json(other.answer) : undefined);
        for (const c of captured) if (!c.location && c.value.length >= 8) body = inBody(body, c.value, c.name);
        step.expect.body = body;
      } else if (other && e.answer?.body !== undefined && e.answer.body === other.answer?.body) step.expect.body = e.answer.body;
      if (leave.some((r) => r.test(decoded(e.path)))) {
        left.push({ test: one.test, why: `not answered: for the owner (${s}, answered ${e.answer?.body?.slice(0, 120) ?? ''})` });
        continue;
      }
      const surroundings = SURROUNDINGS.find((r) => r.method === e.method && r.path.test(decoded(e.path).split('?')[0]))?.how;
      if (surroundings === 'leave') {
        left.push({ test: one.test, why: `of the recorded server's surroundings (${s})` });
        continue;
      }
      if (surroundings === 'status') delete step.expect.body;
      if (surroundings === 'oneNode') step.oneNode = 'the audit log is read from the node that made the change';
      if (surroundings === 'names' && step.expect.body !== undefined) step.expect.body = names(step.expect.body);
      // The dimension of the chores is made with a database's first chore
      // or process and stays: the recorded server had it from an earlier
      // file of the suite, and a server that replays this file alone has it
      // only once this file has made one.
      if (e.method === 'POST' && e.status < 300 && /^\/api\/v1\/(Chores|Processes)$/.test(decoded(e.path).split('?')[0])) choreMade = true;
      if (e.method === 'GET' && !choreMade && /^\/api\/v1\/Dimensions$/.test(decoded(e.path).split('?')[0]) && Array.isArray(step.expect.body?.value)) {
        step.expect.body = { ...step.expect.body, value: step.expect.body.value.filter((d) => d?.Name !== '}Chores') };
      }
      // An asynchronous result still being made is asked for again by the runner.
      if (e.method === 'GET' && /\/_async\(/.test(decoded(e.path))) {
        if (e.status === 202) continue;
        step.poll = true;
      }
      const fresh = !seen.has(all) && !shapes.has(all);
      shapes.add(all);
      if (changes(e)) readBack = new Set();
      // (What the client read after a change, each shape once until the next.)
      const back = e.method === 'GET' && readBack !== undefined && !readBack.has(all);
      if (back) readBack.add(all);
      if (e.method !== 'GET' || fresh || back || e.sessionSet) keep(step); // (a sign-in always: its session's later requests need it)
      else pending.push(step);
    }
  }
  return { steps, left, shapes, repeats };
}

/// Where a value of the server's making came from: the latest earlier answer
/// of the test that holds it (in both runs, each with its own value), as
/// what to capture. `{ step, capture, location?, revive? }`.
function origin(mine, theirs, before, value, theirValue, stepOf, named) {
  for (let j = before - 1; j >= 0; j--) {
    const [a, b] = [mine[j], theirs[j]];
    let capture;
    let location;
    const where = whereIs(json(a.answer), value, [], named);
    if (where && String(at(json(b.answer), where)) === theirValue) capture = `body:${where}`;
    else {
      const loc = a.answerHeaders?.location;
      if (loc && decoded(loc).includes(`'${value}'`)) (capture = 'header:Location'), (location = located(a.path, loc));
    }
    if (!capture) continue;
    const step = stepOf.get(a);
    if (step) return { step, capture, location };
  }
  return undefined;
}

const inPath = (path, value, name) => {
  const forms = [`'${value}'`, `'${encodeURIComponent(value)}'`, `(${value})`];
  for (const f of forms) if (path.includes(f)) return path.split(f).join(f.replace(f.startsWith('(') ? value : f.slice(1, -1), `{{${name}}}`));
  return path;
};

const inBody = (body, value, name) => {
  if (typeof body === 'string') return body === '$any' || body === '$timestamp' || body === '$etag' ? body : body.split(value).join(`{{${name}}}`);
  if (Array.isArray(body)) return body.map((x) => inBody(x, value, name));
  if (body && typeof body === 'object') return Object.fromEntries(Object.entries(body).map(([k, v]) => [k, inBody(v, value, name)]));
  return body;
};

function basic(user, password) {
  return `Basic ${Buffer.from(`${user}:${password}`).toString('base64')}`;
}

/// The scenario file of a group.
export function file(group, steps, what, open = false) {
  if (open) {
    return {
      description: `Requests ${what} sent while it was walked by hand (${group.replace(/_/g, ' ')}), replayed in the order it sent them: every request that changes something, every read of a shape not replayed before and what was read after a change (each shape once until the next change), each with the answer the program was given by this server (recorded through tools/clients/record.mjs and written by tools/clients/replay.mjs; see tools/clients/README.md). The server asked for no sign-in, as the recorded one.`,
      client: true,
      databases: [DATABASE],
      steps,
    };
  }
  return {
    description: `Requests ${what} sent in its scenarios of ${group.replace(/_/g, ' ')}, replayed in the order it sent them: every request that changes something, every read of a shape not replayed before and what was read after a change (each shape once until the next change), each with the answer the client was given by this server and took (recorded with tools/clients/run.mjs --record and written by tools/clients/replay.mjs; see tools/clients/README.md). What differed between two recorded runs is "$any".`,
    client: true,
    databases: [DATABASE],
    security: { Mode: 'Basic', AdminUser: 'Admin', AdminPassword: PASSWORD, PasswordMinimumLength: 12 },
    steps,
  };
}

function main(argv) {
  const args = { only: [], leave: [], prefix: 'scripting', what: "a scripting client's library" };
  const files = [];
  for (let i = 0; i < argv.length; i++) {
    if (argv[i] === '--only') args.only.push(argv[++i]);
    else if (argv[i] === '--leave') args.leave.push(new RegExp(argv[++i]));
    else if (argv[i] === '--open') args.open = true;
    else if (argv[i].startsWith('--')) args[argv[i].slice(2)] = argv[++i];
    else files.push(argv[i]);
  }
  if (files.length !== 2 || !args.out || !args.from) {
    console.error('usage: node tools/clients/replay.mjs <first.jsonl> <second.jsonl> --out <folder> --from <number> [--prefix scripting] [--what "a scripting client\'s library"] [--only <group>]... [--summary <file.json>]');
    return 1;
  }
  const [first, second] = files.map((f) => tests(readFileSync(f, 'utf8'), args.whole));
  const groups = [...new Set(first.map((t) => t.group))].filter((g) => !args.only.length || args.only.includes(g));
  const seen = new Set();
  const summary = [];
  let number = Number(args.from);
  mkdirSync(args.out, { recursive: true });
  for (const group of groups) {
    const { steps, left, shapes, repeats } = scenario(first.filter((t) => t.group === group), second.filter((t) => t.group === group), seen, { open: args.open, leave: args.leave });
    for (const s of shapes) seen.add(s);
    const name = `${String(number++).padStart(2, '0')}_${args.prefix}_${group}.json`;
    // (A step a line: a change of one is a line of a diff.)
    const { steps: all, ...head } = file(group, steps, args.what, args.open);
    writeFileSync(join(args.out, name), `${JSON.stringify(head, null, 2).slice(0, -2)},\n  "steps": [\n${all.map((s) => `    ${JSON.stringify(s)}`).join(',\n')}\n  ]\n}\n`);
    const requests = first.filter((t) => t.group === group).reduce((n, t) => n + t.entries.length, 0);
    summary.push({ file: name, requests, steps: steps.length, shapes: shapes.size, tests: first.filter((t) => t.group === group).length, repeats, left });
    console.log(`${name}: ${steps.length} steps of ${requests} requests, ${shapes.size} shapes; of ${first.filter((t) => t.group === group).length} scenarios ${repeats.length} sent nothing new${left.length ? `, ${left.length} left out` : ''}`);
  }
  console.log(`${summary.reduce((n, s) => n + s.steps, 0)} steps, ${seen.size} shapes in ${summary.length} scenarios`);
  if (args.summary) writeFileSync(args.summary, JSON.stringify(summary, null, 1));
  return 0;
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) process.exitCode = main(process.argv.slice(2));
