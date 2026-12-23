// bedrock (a library of TurboIntegrator processes) against the server that
// tools/clients/run.mjs started: every process is posted and compiled, and
// one scenario of each family is run and its result checked.
//
//   node tools/clients/bedrock/run.mjs <processes-all.json>
//
// bedrock is not in the repository and no part of its text is: its licence
// does not allow publishing it. The file is the asset `processes-all.json` of
// its release (see ASSET below), fetched into the tools folder; it is used
// only when its SHA-256 is the recorded one.
//
// Exit status: 0 when every process was posted, the number that compile is
// not below COMPILE_AT_LEAST and every scenario gave its expected result;
// 1 otherwise. The processes that do not compile are listed by cause: they
// are the measure of how much of the process language is answered, and no
// failure in themselves.
import { createHash } from 'node:crypto';
import { readFileSync, writeFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

export const ASSET = {
  version: '4.1.4',
  url: 'https://github.com/cubewise-code/bedrock/releases/download/v4.1.4/processes-all.json',
  folder: 'bedrock-4.1.4',
  file: 'processes-all.json',
  sha256: '37de8b82f7f483bad8e7fce899c8c196d187c1b038f61c86ea899454d6735012',
  processes: 91,
};

/// The fewest processes that must compile (the number at the last run: a
/// server that compiles fewer has lost something).
export const COMPILE_AT_LEAST = 88;

/// The asset's processes, or why it is not used.
export function processes(bytes, asset = ASSET) {
  const sha256 = createHash('sha256').update(bytes).digest('hex');
  if (sha256 !== asset.sha256) return { refused: `its SHA-256 is ${sha256}, not the recorded ${asset.sha256} (bedrock ${asset.version})` };
  const list = JSON.parse(bytes.toString('utf8')).value;
  return list.length === asset.processes ? { list } : { refused: `it holds ${list.length} processes, not ${asset.processes}` };
}

/// A process as it is posted: what the server made up for its answer
/// (`@odata...`, `HasSecurityAccess`) is left out.
export function posted(process) {
  return Object.fromEntries(Object.entries(process).filter(([k]) => !k.startsWith('@') && k !== 'HasSecurityAccess'));
}

/// The causes of what did not compile, most frequent first: an error's text
/// without the names and numbers in it.
export function causes(failures) {
  const by = new Map();
  for (const f of failures) {
    const cause = f.message.replace(/"[^"]*"|'[^']*'/g, '<name>').replace(/\b\d+\b/g, 'N');
    by.set(cause, [...(by.get(cause) ?? []), f.name]);
  }
  return [...by.entries()].sort((a, b) => b[1].length - a[1].length);
}

/// One scenario of each family of processes, on the model the driver put
/// into the server (cube Plimth of Quindle and Vexmoor: Quindle One has 3 of
/// Vexcount and 12.5 of Vexweight, Quindle Two 4 of Vexcount). `run`: the
/// process and its parameters (those not named keep their defaults).
/// `check`: what must be so afterwards, worked out by hand; it returns what
/// is wrong, or nothing. `known`: why the scenario does not give its result
/// on this server yet: it is then listed and no failure, and a failure on
/// the day it gives it (the mark is taken out with the fix).
const HIER = (d) => `Dimensions('${d}')/Hierarchies('${d}')`;
const same = (got, want) => (JSON.stringify(got) === JSON.stringify(want) ? undefined : `${JSON.stringify(got)}, not ${JSON.stringify(want)}`);
const listed = async (call, path) => ((await call('GET', `${path}${path.includes('?') ? '&' : '?'}$select=Name`)).json?.value ?? []).map((v) => v.Name);
const cells = async (call, cube, rows, columns) => {
  const a = await call('POST', 'ExecuteMDX?$expand=Cells($select=Value)', { MDX: `SELECT {${columns}} ON 0, {${rows}} ON 1 FROM [${cube}]` });
  return (a.json?.Cells ?? []).map((c) => c.Value);
};
export const SCENARIOS = [
  {
    family: 'cube',
    title: 'a cube is created of two dimensions',
    run: ['}bedrock.cube.create', { pCube: 'Bramble Cube', pDims: 'Quindle&Vexmoor' }],
    check: async (call) => same(await listed(call, "Cubes('Bramble Cube')/Dimensions"), ['Quindle', 'Vexmoor']),
  },
  {
    family: 'cube.data',
    title: 'the cells of one element are copied to another',
    run: ['}bedrock.cube.data.copy', { pCube: 'Plimth', pFilter: 'Quindle\u00a6Quindle One', pEleMapping: 'Quindle\u00a6Quindle One->Quindle Two', pTemp: 1 }],
    // Quindle Two becomes what Quindle One is (3 and 12.5); the total 6 and 25.
    check: async (call) => same(await cells(call, 'Plimth', '[Quindle].[Quindle].[Quindle One],[Quindle].[Quindle].[Quindle Two],[Quindle].[Quindle].[All Quindles]', '[Vexmoor].[Vexmoor].[Vexcount],[Vexmoor].[Vexmoor].[Vexweight]'), [3, 12.5, 3, 12.5, 6, 25]),
  },
  {
    family: 'dim',
    title: 'a dimension is cloned with its elements and its total',
    run: ['}bedrock.dim.clone', { pSrcDim: 'Quindle', pTgtDim: 'Quindle Twin' }],
    check: async (call) => same([await listed(call, `${HIER('Quindle Twin')}/Elements`), await listed(call, `${HIER('Quindle Twin')}/Elements('All Quindles')/Components`)], [['Quindle One', 'Quindle Two', 'All Quindles'], ['Quindle One', 'Quindle Two']]),
  },
  {
    family: 'dim.attr',
    title: 'a text attribute is added to a dimension',
    run: ['}bedrock.dim.attr.create', { pDim: 'Vexmoor', pAttr: 'Shade', pAttrType: 'S' }],
    check: async (call) => same(await listed(call, `${HIER('Vexmoor')}/ElementAttributes`), ['Shade']),
  },
  {
    family: 'hier',
    title: 'an element is added to a hierarchy',
    run: ['}bedrock.hier.element.create', { pDim: 'Vexmoor', pHier: 'Vexmoor', pEle: 'Vexheight', pEleType: 'N' }],
    check: async (call) => same(await listed(call, `${HIER('Vexmoor')}/Elements`), ['Vexcount', 'Vexweight', 'Vexheight']),
  },
  {
    family: 'hier.sub',
    title: 'a subset is made of the leaves by an MDX expression and kept',
    run: ['}bedrock.hier.sub.create.bymdx', { pDim: 'Quindle', pHier: 'Quindle', pSub: 'Quindle Leaves', pMDXExpr: '{TM1FILTERBYLEVEL({TM1SUBSETALL([Quindle].[Quindle])}, 0)}', pConvertToStatic: 1, pTemp: 0 }],
    check: async (call) => same(await listed(call, `${HIER('Quindle')}/Subsets('Quindle Leaves')/Elements`), ['Quindle One', 'Quindle Two']),
  },
  {
    family: 'security',
    title: 'a group is created',
    run: ['}bedrock.security.group.create', { pGroup: 'Bramble Readers' }],
    check: async (call) => same((await listed(call, 'Groups')).filter((g) => g === 'Bramble Readers'), ['Bramble Readers']),
  },
  {
    family: 'server',
    title: 'a wait of a second takes a second',
    run: ['}bedrock.server.wait', { pWaitSec: 1 }],
    check: async (_call, took) => (took >= 1000 ? undefined : `it took ${took} ms`),
  },
  {
    family: 'chore',
    title: 'the check of a chore\'s hours passes within them',
    run: ['}bedrock.chore.execution.check', { pStartTime: 0, pEndTime: 24 }],
    check: async () => undefined,
  },
];

/// Runs the scenarios; the lines to print and whether any failed.
export async function scenarios(call, list = SCENARIOS, has = () => true) {
  const lines = [];
  let failed = false;
  for (const s of list) {
    const [name, parameters] = s.run;
    let problem;
    if (!has(name)) problem = 'the process does not compile';
    else {
      const began = Date.now();
      const a = await call('POST', `Processes(${quoted(name)})/tm1.ExecuteWithReturn?$expand=*`, { Parameters: Object.entries(parameters).map(([Name, Value]) => ({ Name, Value })) });
      const status = a.json?.ProcessExecuteStatusCode;
      if (status !== 'CompletedSuccessfully') {
        const file = a.json?.ErrorLogFile?.Filename;
        const log = file ? (await call('GET', `ErrorLogFiles(${quoted(file)})/Content`)).text.trim().split('\n').slice(0, 2).join(' | ') : '';
        problem = `${status ?? `${a.status}: ${a.json?.error?.message ?? a.text.slice(0, 200)}`}${log ? ` (${log.slice(0, 300)})` : ''}`;
      } else problem = await s.check(call, Date.now() - began);
    }
    const what = `${s.family}: ${s.title} (${name})`;
    if (s.known !== undefined) {
      if (problem === undefined) {
        failed = true;
        lines.push(`  FAILED ${what}: gives its result now; take its mark out ("${s.known}")`);
      } else lines.push(`  not yet ${what}: ${s.known} [${problem}]`);
    } else if (problem !== undefined) {
      failed = true;
      lines.push(`  FAILED ${what}: ${problem}`);
    } else lines.push(`  ok ${what}`);
  }
  return { lines, failed };
}

function client(env) {
  const base = env.SALTYDB_CLIENT_BASE_URL;
  if (!base) throw new Error('SALTYDB_CLIENT_BASE_URL is not set: run this through node tools/clients/run.mjs');
  const authorization = `Basic ${Buffer.from(`${env.SALTYDB_CLIENT_USER}:${env.SALTYDB_CLIENT_PASSWORD}`).toString('base64')}`;
  return async (method, path, body) => {
    const answer = await fetch(`${base}/${path}`, { method, headers: { authorization, 'content-type': 'application/json' }, body: body === undefined ? undefined : JSON.stringify(body), signal: AbortSignal.timeout(120000) });
    const text = await answer.text();
    let json;
    try {
      json = text ? JSON.parse(text) : undefined;
    } catch {
      json = undefined;
    }
    return { status: answer.status, text, json };
  };
}

const quoted = (name) => `'${encodeURIComponent(name.replace(/'/g, "''"))}'`;

async function main(file) {
  const read = processes(readFileSync(file));
  if (read.refused) {
    console.log(`FAILED: ${file} is not used: ${read.refused}`);
    return 1;
  }
  const call = client(process.env);
  let failed = false;

  // 1. Every process is posted.
  const notPosted = [];
  for (const p of read.list) {
    const a = await call('POST', 'Processes', posted(p));
    if (a.status !== 201) notPosted.push({ name: p.Name, message: `${a.status}: ${a.json?.error?.message ?? a.text.slice(0, 200)}` });
  }
  console.log(`posted: ${read.list.length - notPosted.length} of ${read.list.length}`);
  for (const [cause, names] of causes(notPosted)) console.log(`  not posted (${names.length}): ${cause}\n    ${names.join(', ')}`);
  failed ||= notPosted.length > 0;

  // 2. Every process is compiled.
  const notCompiled = [];
  for (const p of read.list) {
    if (notPosted.some((n) => n.name === p.Name)) continue;
    const a = await call('POST', `Processes(${quoted(p.Name)})/tm1.Compile`);
    const errors = a.json?.value;
    if (![200, 201].includes(a.status) || !Array.isArray(errors)) notCompiled.push({ name: p.Name, message: `${a.status}: ${a.json?.error?.message ?? a.text.slice(0, 200)}` });
    // (The cause is the error's first line: the lines after it quote the process.)
    else if (errors.length) notCompiled.push({ name: p.Name, message: String(errors[0].Message ?? JSON.stringify(errors[0])).split('\n')[0], detail: errors });
  }
  const compiled = read.list.length - notPosted.length - notCompiled.length;
  console.log(`compiled: ${compiled} of ${read.list.length}`);
  for (const [cause, names] of causes(notCompiled)) console.log(`  does not compile (${names.length}): ${cause}\n    ${names.join(', ')}`);
  // (For looking into a cause: the errors in full, into a file outside the repository.)
  if (process.env.SALTYDB_BEDROCK_DETAIL) writeFileSync(process.env.SALTYDB_BEDROCK_DETAIL, JSON.stringify(notCompiled, null, 1));
  if (compiled < COMPILE_AT_LEAST) {
    console.log(`FAILED: ${compiled} processes compile, ${COMPILE_AT_LEAST} did`);
    failed = true;
  }
  // 3. A scenario of each family.
  const ran = await scenarios(call, SCENARIOS, (name) => !notPosted.some((n) => n.name === name) && !notCompiled.some((n) => n.name === name));
  console.log(`scenarios: ${ran.lines.filter((l) => l.startsWith('  ok ')).length} of ${SCENARIOS.length} gave their result`);
  for (const line of ran.lines) console.log(line);
  failed ||= ran.failed;
  return failed ? 1 : 0;
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  if (!process.argv[2]) {
    console.error('usage: node tools/clients/bedrock/run.mjs <processes-all.json> (through node tools/clients/run.mjs --only bedrock)');
    process.exit(1);
  }
  process.exitCode = await main(process.argv[2]);
}
