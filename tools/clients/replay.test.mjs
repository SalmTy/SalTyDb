// node --test tools/clients/replay.test.mjs
// How a recording becomes replay scenarios; needs neither a client nor a server.
import assert from 'node:assert/strict';
import { test } from 'node:test';
import { scenarios as bedrockScenarios } from './bedrock/run.mjs';
import { changes, expected, located, PASSWORD, scenario, selfContained, shape, tests, unnamed, whereIs, whole } from './replay.mjs';

const entry = (n, method, path, status, more = {}) => ({ n, method, path, status, headers: { accept: 'application/json' }, answerHeaders: { 'content-type': 'application/json' }, answer: {}, ...more });
const answered = (body) => ({ answer: { body: JSON.stringify(body) } });

test('a recording is cut into the suite\'s scenarios at its marks, without the client\'s name', () => {
  const text = [{ n: 0, method: 'GET', path: '/before' }, { mark: 'test_cells_read.py::test_a_cell_is_read[tm1py]' }, entry(1, 'GET', "/api/v1/Cubes('tm1py_x')", 200), { mark: 'test_run_mdxpy.py::test_two' }]
    .map((e) => JSON.stringify(e)).join('\n');
  const cut = tests(text);
  assert.deepEqual(cut.map((t) => [t.group, t.test, t.entries.length]), [['cells_read', 'a cell is read client', 1], ['run_mdx_builder', 'two', 0]]);
  assert.equal(cut[0].entries[0].path, "/api/v1/Cubes('client_x')");
  assert.equal(unnamed('"TM1py" "Arc/6.1.0" "Arc Server"'), '"Client" "Tool/6.1.0" "Tool Server"');
  // A recording of a program walked by hand has no marks: it is one scenario.
  assert.deepEqual(tests(JSON.stringify(entry(1, 'GET', '/api/v1/Cubes', 200)), 'screens').map((t) => [t.group, t.entries.length]), [['screens', 1]]);
});

test('a shape is a request without the names it asks of', () => {
  assert.equal(shape(entry(1, 'GET', "/api/v1/Cubes('A%20b')/Views('v')?$top=5&$select=Name", 200)), "GET /api/v1/Cubes('*')/Views('*')?$select=Name&$top=N -> 200");
  assert.notEqual(shape(entry(1, 'GET', '/api/v1/Cubes', 200)), shape(entry(1, 'GET', '/api/v1/Cubes', 404)));
  // With its body: the properties' names, and the text of a statement without its names.
  const mdx = (text) => whole(entry(1, 'POST', '/api/v1/ExecuteMDX', 201, { body: JSON.stringify({ MDX: text }) }));
  assert.equal(mdx('SELECT {[a].[b].Members} ON 0 FROM [c]'), mdx('SELECT {[x].[y].Members}  ON 0 FROM [z]'));
  assert.notEqual(mdx('SELECT {[a].[b].Members} ON 0 FROM [c]'), mdx('SELECT {[a].[b].Children} ON 0 FROM [c]'));
  const made = (body) => whole(entry(1, 'POST', '/api/v1/Dimensions', 201, { body: JSON.stringify(body) }));
  assert.equal(made({ Name: 'a' }), made({ Name: 'b' }));
  assert.notEqual(made({ Name: 'a' }), made({ Name: 'a', Hierarchies: [] }));
});

test('what differs between two runs is not expected', () => {
  assert.deepEqual(expected({ a: 1, t: '2026-12-22T10:00:00.123Z', id: 'x', list: [1, 2], o: { k: 1 } }, { a: 1, t: '2026-12-22T10:05:00.456Z', id: 'y', list: [1], o: { other: 1 } }), { a: 1, t: '$timestamp', id: '$any', list: '$any', o: '$any' });
  assert.deepEqual(expected({ '@odata.etag': 'W/"1"', ID: 7, LSN: 3, Name: 'n', Level: 7 }, { '@odata.etag': 'W/"1"', ID: 7, LSN: 3, Name: 'n', Level: 7 }), { '@odata.etag': '$etag', ID: '$any', LSN: '$any', Name: 'n', Level: 7 });
  assert.equal(expected({ ID: 'aY6X7kbiRUDAAAAA' }, { ID: 'aY6X7kbiRUDAAAAA' }).ID, '$any');
  assert.equal(expected({ ID: 'Blobs' }, { ID: 'Blobs' }).ID, 'Blobs');
});

test('where a value is in an answer, and where a Location leads', () => {
  assert.equal(whereIs({ value: [{ ID: 'a' }, { ID: 'b' }] }, 'b'), 'value.1.ID');
  assert.equal(whereIs({ ID: 12 }, '12'), 'ID');
  assert.equal(whereIs({ Name: '12' }, '12', [], /^ID$/), undefined);
  assert.equal(located("/api/v1/Cubes('a')/Views('b')/tm1.Execute", "../../_async('x')"), "/api/v1/_async('x')");
  assert.equal(located('/api/v1/ExecuteMDX', "_async('x')"), "/api/v1/_async('x')");
});

test('a scenario that changes only what it makes and deletes is self-contained', () => {
  const post = (path, body, status = 201) => entry(1, 'POST', `/api/v1/${path}`, status, { body: JSON.stringify(body) });
  const made = [post('Dimensions', { Name: 'D' }), entry(2, 'PATCH', "/api/v1/Dimensions('D')/Hierarchies('D')", 200, { body: '{}' }), entry(3, 'DELETE', "/api/v1/Dimensions('d')", 204)];
  assert.equal(selfContained(made), true);
  assert.equal(selfContained(made.slice(0, 2)), false, 'not deleted');
  assert.equal(selfContained([entry(1, 'PATCH', "/api/v1/Cubes('Other')", 200, { body: '{}' })]), false, 'not its own');
  assert.equal(selfContained([post('ExecuteMDX', { MDX: 'x' }), entry(2, 'DELETE', "/api/v1/Cellsets('abc')", 204), post('ActiveSession/tm1.Close', {}, 204), entry(4, 'GET', '/api/v1/Cubes', 200)]), true);
  assert.equal(selfContained([post("Processes('p')/tm1.ExecuteWithReturn", {})]), false, 'a process may change anything');
  assert.equal(selfContained([post('Dimensions', { Name: 'D' }, 400)]), true, 'a refused request changed nothing');
});

test('a group becomes steps: sessions, captured values, reads of new shapes only', () => {
  const run = (cellset, session) => [
    {
      group: 'g',
      test: 'one',
      entries: [
        entry(1, 'GET', '/api/v1/Configuration/ProductVersion/$value', 200, { user: 'Admin', sessionSet: session, answerHeaders: { 'content-type': 'text/plain', 'set-cookie': ['TM1SessionId=(set); Path=/'] }, answer: { body: '11.8' } }),
        entry(2, 'POST', '/api/v1/ExecuteMDX', 201, { session, body: '{"MDX":"SELECT"}', ...answered({ ID: cellset, At: `2026-12-22T10:00:0${session.length}Z` }) }),
        entry(3, 'GET', `/api/v1/Cellsets('${cellset}')/Cells`, 200, { session, ...answered({ value: [{ Value: 1 }] }) }),
        entry(4, 'GET', `/api/v1/Cellsets('${cellset}')/Cells`, 200, { session, ...answered({ value: [{ Value: 1 }] }) }),
        entry(5, 'DELETE', `/api/v1/Cellsets('${cellset}')`, 204, { session }),
        entry(6, 'PATCH', "/api/v1/Cubes('Plimth')", 204, { session, body: '{"Rules":""}' }),
      ],
    },
  ];
  const { steps, left, repeats } = scenario(run('aaaaaaaaaaaaaaaa', 'one'), run('bbbbbbbbbbbbbbbb', 'three'));
  assert.deepEqual([left, repeats], [[], []]);
  const own = steps.filter((s) => !s.name.startsWith('model:'));
  // The second read of the cells is a shape seen: left out. The seed comes first, and signs out.
  assert.deepEqual(own.map((s) => `${s.method} ${s.path}`), ['GET /api/v1/Configuration/ProductVersion/$value', 'POST /api/v1/ExecuteMDX', "GET /api/v1/Cellsets('{{v1}}')/Cells", "DELETE /api/v1/Cellsets('{{v1}}')", "PATCH /api/v1/Cubes('Plimth')"]);
  assert.equal(steps.filter((s) => s.name.startsWith('model:')).at(-1).path, '/api/v1/ActiveSession/tm1.Close');
  // The sign-in: the replay's own password, the cookie's name expected; the rest by the session.
  assert.equal(own[0].headers.Authorization, `Basic ${Buffer.from(`Admin:${PASSWORD}`).toString('base64')}`);
  assert.deepEqual(own[0].expect, { status: 200, headers: { 'Set-Cookie': '$starts:TM1SessionId=' }, body: '11.8' });
  assert.deepEqual(own.map((s) => s.session), ['s1', 's1', 's1', 's1', 's1']);
  // The cellset's name is captured where it came, and what differed is any.
  assert.deepEqual(own[1].capture, { v1: 'body:ID' });
  assert.deepEqual(own[1].expect.body, { ID: '$any', At: '$timestamp' });
  assert.deepEqual(own[2].expect.body, { value: [{ Value: 1 }] });
  // Two runs that did not send the same requests: the scenario of the suite is left out.
  const other = run('bbbbbbbbbbbbbbbb', 'three');
  other[0].entries.pop();
  assert.match(scenario(run('aaaaaaaaaaaaaaaa', 'one'), other).left[0].why, /did not send the same requests \(6 and 5/);
});

test('what a client reads after a change is kept, each shape once until the next change', () => {
  // (Of the reads of a shape seen before only the first was kept: three
  // changes of a subset's elements were held to their status alone, and a
  // handler that kept the first of the elements passed the replay.)
  const elements = (n, names) => entry(n, 'GET', "/api/v1/Dimensions('D')/Hierarchies('D')/Subsets('s')/Elements?$select=Name", 200, answered({ value: names.map((Name) => ({ Name })) }));
  const put = (n) => entry(n, 'PUT', "/api/v1/Dimensions('D')/Hierarchies('D')/Subsets('s')/Elements/$ref", 204, { body: '[]' });
  const run = () => [
    {
      group: 'g',
      test: 'one',
      entries: [
        elements(1, []), // a new shape: kept
        elements(2, []), // seen, and nothing changed since: left out
        put(3),
        elements(4, ['a', 'b']), // read back: kept
        elements(5, ['a', 'b']), // again, with no change between: left out
        entry(6, 'GET', '/api/v1/Cubes', 200, answered({ value: [] })), // another shape after the change: kept
        entry(7, 'POST', '/api/v1/ExecuteMDX', 201, { body: '{"MDX":"SELECT"}', ...answered({ Cells: [] }) }), // changes nothing
        elements(8, ['a', 'b']), // so this is still a repeat: left out
        put(9),
        elements(10, ['c']), // read back after the next change: kept
        entry(11, 'DELETE', "/api/v1/Dimensions('D')/Hierarchies('D')/Subsets('s')", 400), // refused: no change
        elements(12, ['c']), // left out
      ],
    },
  ];
  const { steps } = scenario(run(), run(), new Set(), { open: true });
  const own = steps.filter((s) => !s.name.startsWith('model:'));
  assert.deepEqual(own.map((s) => `${s.method} ${s.expect.status} ${JSON.stringify(s.expect.body?.value?.map((v) => v.Name))}`), [
    'GET 200 []', 'PUT 204 undefined', 'GET 200 ["a","b"]', 'GET 200 []', 'POST 201 undefined', 'PUT 204 undefined', 'GET 200 ["c"]', 'DELETE 400 undefined',
  ]);
  // What counts as a change.
  assert.equal(changes(put(1)), true);
  assert.equal(changes(elements(1, [])), false);
  assert.equal(changes(entry(1, 'POST', '/api/v1/ExecuteMDX?$expand=Cells', 201)), false);
  assert.equal(changes(entry(1, 'POST', "/api/v1/Cubes('c')/Views('v')/tm1.Execute", 201)), false);
  assert.equal(changes(entry(1, 'POST', '/api/v1/ActiveSession/tm1.Close', 204)), false);
  assert.equal(changes(entry(1, 'DELETE', "/api/v1/Cellsets('abc')", 204)), false);
  assert.equal(changes(entry(1, 'PATCH', "/api/v1/Cellsets('abc')/Cells", 204)), true);
  assert.equal(changes(entry(1, 'POST', "/api/v1/Processes('p')/tm1.ExecuteWithReturn", 201)), true);
  assert.equal(changes(entry(1, 'POST', '/api/v1/Dimensions', 400)), false);
});

test('a sign-in refused after a password was changed is replayed with the password of before', () => {
  const sign = (n, user, status) => entry(n, 'GET', '/api/v1/Configuration/ProductVersion/$value', status, { user, ...(status === 200 ? { sessionSet: `s${n}`, answerHeaders: { 'content-type': 'text/plain', 'set-cookie': ['TM1SessionId=(set); Path=/'] } } : {}), answer: { body: status === 200 ? '11.8' : '' } });
  const run = () => [
    {
      group: 'g',
      test: 'one',
      entries: [
        entry(1, 'POST', '/api/v1/Users', 201, { body: JSON.stringify({ Name: 'Dorrit', Password: 'first-password' }) }),
        sign(2, 'Dorrit', 200),
        entry(3, 'PATCH', "/api/v1/Users('Dorrit')", 200, { body: JSON.stringify({ Password: 'second-password' }) }),
        sign(4, 'Dorrit', 401), // with the old one
        sign(5, 'Dorrit', 200), // with the new one
        entry(6, 'DELETE', "/api/v1/Users('Dorrit')", 204),
        entry(7, 'POST', '/api/v1/Users', 201, { body: JSON.stringify({ Name: 'Dorrit', Password: 'third-password' }) }),
        entry(8, 'PATCH', "/api/v1/Users('Dorrit')", 200, { body: JSON.stringify({ Enabled: false }) }),
        sign(9, 'Dorrit', 401), // made again and disabled: no password of before, the one it has
      ],
    },
  ];
  const { steps } = scenario(run(), run(), new Set(), { open: false });
  const sent = steps.filter((s) => s.path.endsWith('ProductVersion/$value')).map((s) => [Buffer.from(s.headers.Authorization.slice(6), 'base64').toString(), s.expect.status]);
  assert.deepEqual(sent, [['Dorrit:first-password', 200], ['Dorrit:first-password', 401], ['Dorrit:second-password', 200], ['Dorrit:third-password', 401]]);
});

test('the dimension of the chores is expected in a list of dimensions only once the file has made a chore or a process', () => {
  const list = (n) => entry(n, 'GET', '/api/v1/Dimensions?$select=Name', 200, answered({ value: [{ Name: 'Quindle' }, { Name: '}Chores' }] }));
  const run = (made) => [
    {
      group: 'g',
      test: 'one',
      entries: [list(1), entry(2, 'POST', `/api/v1/${made}`, 201, { body: '{"Name":"c"}' }), list(3)],
    },
  ];
  for (const made of ['Chores', 'Processes']) {
    const { steps } = scenario(run(made), run(made), new Set(), { open: true });
    const lists = steps.filter((s) => s.path.startsWith('/api/v1/Dimensions?')).map((s) => s.expect.body.value.map((d) => d.Name));
    assert.deepEqual(lists, [['Quindle'], ['Quindle', '}Chores']], made);
  }
  // (A refused one made nothing.)
  const refused = () => [{ group: 'g', test: 'one', entries: [entry(1, 'POST', '/api/v1/Processes', 400, { body: '{"Name":"c"}' }), list(2)] }];
  assert.deepEqual(scenario(refused(), refused(), new Set(), { open: true }).steps.at(-1).expect.body.value.map((d) => d.Name), ['Quindle']);
});

test('bedrock: a scenario marked as not yet giving its result fails on the day it does', async () => {
  const call = async () => ({ status: 200, json: { ProcessExecuteStatusCode: 'CompletedSuccessfully' }, text: '' });
  const list = (more) => [{ family: 'f', title: 't', run: ['p', { a: 1 }], check: async () => undefined, ...more }];
  assert.deepEqual(await bedrockScenarios(call, list({})), { lines: ['  ok f: t (p)'], failed: false });
  assert.equal((await bedrockScenarios(call, list({ check: async () => 'wrong' }))).failed, true);
  assert.equal((await bedrockScenarios(call, list({ known: 'why', check: async () => 'wrong' }))).failed, false);
  assert.match((await bedrockScenarios(call, list({ known: 'why' }))).lines[0], /FAILED.*take its mark out/);
  assert.match((await bedrockScenarios(call, list({}), () => false)).lines[0], /FAILED.*does not compile/);
});
