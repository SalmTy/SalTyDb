// Counts of a run of tm1py-suite.mjs and its failures by cause (the server's message, or the
// first line of the failure), most frequent first; --list names every test under its cause.
//   node tools/clients/tm1py-suite-stats.mjs <out folder> [--list]
import fs from 'node:fs';
const dir = process.argv[2];
const un = (s) => s.replace(/&quot;/g, '"').replace(/&apos;/g, "'").replace(/&lt;/g, '<').replace(/&gt;/g, '>').replace(/&#10;/g, '\n').replace(/&#13;/g, '\r').replace(/&amp;/g, '&');
const totals = { passed: 0, failed: 0, error: 0, skipped: 0 };
const causes = new Map();
const perFile = [];
for (const f of fs.readdirSync(dir).filter((f) => f.endsWith('.xml')).sort()) {
  const xml = fs.readFileSync(`${dir}/${f}`, 'utf8');
  const t = { passed: 0, failed: 0, error: 0, skipped: 0 };
  const re = /<testcase ([^>]*?)(\/>|>([\s\S]*?)<\/testcase>)/g;
  let m;
  while ((m = re.exec(xml))) {
    const name = /name="([^"]*)"/.exec(m[1])[1];
    const body = m[3] || '';
    let kind = 'passed';
    if (/<failure/.test(body)) kind = 'failed';
    else if (/<error/.test(body)) kind = 'error';
    else if (/<skipped/.test(body)) kind = 'skipped';
    t[kind]++;
    if (kind === 'failed' || kind === 'error') {
      const msg = un((/message="([^"]*)"/.exec(body) || [, ''])[1]);
      let cause = (/"message":"((?:[^"\\]|\\.)*)"/.exec(msg) || [])[1];
      if (cause && /ProcessAborted|ProcessError/.test(msg)) cause = 'process: ' + ((/"ProcessError":"((?:[^"\\]|\\.)*)"/.exec(msg) || [, cause])[1]).slice(0, 110);
      if (!cause) cause = msg.split('\n')[0].slice(0, 140);
      cause = cause.replace(/'[^']{0,80}'/g, "'…'").replace(/\\"[^"\\]{0,80}\\"/g, '"…"').replace(/\d{6,}/g, 'N').replace(/\b[0-9a-f]{8,}\b/g, 'H');
      cause = cause.replace(/\[[^\]]{0,160}\]/g, '[…]').replace(/^Function .* requires TM1 server version.*$/, 'the test asks for a server version this server does not report (a newer reference server)');
      if (!causes.has(cause)) causes.set(cause, []);
      causes.get(cause).push(`${f.replace('.xml', '')}::${name}`);
    }
  }
  for (const k of Object.keys(t)) totals[k] += t[k];
  perFile.push(`${f.replace('.xml', '')}: ${t.passed} passed, ${t.failed} failed, ${t.error} errors, ${t.skipped} skipped`);
}
console.log(perFile.join('\n'));
console.log('\nTOTAL', JSON.stringify(totals), 'of', Object.values(totals).reduce((a, b) => a + b, 0));
console.log('\nBY CAUSE');
for (const [c, tests] of [...causes.entries()].sort((a, b) => b[1].length - a[1].length)) {
  console.log(`${String(tests.length).padStart(4)}  ${c}`);
  if (process.argv.includes('--list')) for (const t of tests) console.log(`        ${t}`);
  else console.log(`        e.g. ${tests[0]}`);
}
