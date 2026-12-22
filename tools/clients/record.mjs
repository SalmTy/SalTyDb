// A logging reverse proxy: stands between a client product and a SalTyDB
// server and writes down every request the client made and what it was
// answered, one JSON object a line. The recordings show what a client really
// sends (the input of the replay tests of the server's suite) and are the
// evidence for what the README says was exercised.
//
//   node tools/clients/record.mjs --to http://127.0.0.1:8080 --out requests.jsonl [--listen 0]
//
// It prints the address to point the client at and runs until it is stopped.
// `node tools/clients/run.mjs --record <file>` puts it in front of the server
// the driver starts.
//
// What is written: method, path with its query, the request's headers and
// body, the status, the answer's headers and body. Credentials are not: the
// values of `Authorization`, `Cookie` and `Set-Cookie` are replaced by their
// scheme or the cookie's name and `(set)`. A body that is not text is written
// as base64 (`bodyBase64`). The client's `Accept-Encoding` is recorded and not
// passed on, so that the answers are recorded as text and not compressed.
import { appendFileSync, writeFileSync } from 'node:fs';
import http from 'node:http';
import { fileURLToPath } from 'node:url';

/// A header's value with what signs a user in taken out.
export function redact(name, value) {
  const one = (v) => {
    switch (name.toLowerCase()) {
      case 'authorization': return `${String(v).split(' ')[0]} (set)`;
      case 'cookie': return String(v).split(';').map((c) => `${c.split('=')[0].trim()}=(set)`).join('; ');
      case 'set-cookie': {
        const [first, ...rest] = String(v).split(';');
        return [`${first.split('=')[0].trim()}=(set)`, ...rest].join(';');
      }
      default: return v;
    }
  };
  return Array.isArray(value) ? value.map(one) : one(value);
}

const redacted = (headers) => Object.fromEntries(Object.entries(headers).map(([k, v]) => [k, redact(k, v)]));

/// A body as it is recorded: text where it is text, base64 otherwise.
export function recorded(buffer) {
  if (buffer.length === 0) return {};
  const text = buffer.toString('utf8');
  return Buffer.from(text, 'utf8').equals(buffer) ? { body: text } : { bodyBase64: buffer.toString('base64') };
}

/// Starts the proxy in front of `to` (an origin: `http://host:port`), on
/// `listen` (0: a free port) of this machine. Each exchange is given to
/// `write` when its answer has been passed on whole. Resolves to
/// `{ port, close() }`.
export function record({ to, listen = 0, write }) {
  const upstream = new URL(to);
  if (upstream.protocol !== 'http:') throw new Error(`record: only a plain http server can be recorded, not ${to}`);
  let number = 0;
  const server = http.createServer((req, res) => {
    const chunks = [];
    req.on('data', (c) => chunks.push(c));
    req.on('end', () => {
      const body = Buffer.concat(chunks);
      const entry = { n: ++number, method: req.method, path: req.url, headers: redacted(req.headers), ...recorded(body) };
      const headers = { ...req.headers };
      delete headers['accept-encoding'];
      const out = http.request(
        { host: upstream.hostname, port: upstream.port, method: req.method, path: req.url, headers },
        (answer) => {
          const parts = [];
          answer.on('data', (c) => parts.push(c));
          answer.on('end', () => {
            const text = Buffer.concat(parts);
            res.writeHead(answer.statusCode, answer.headers);
            res.end(text);
            write({ ...entry, status: answer.statusCode, answerHeaders: redacted(answer.headers), answer: recorded(text) });
          });
        },
      );
      out.on('error', (e) => {
        res.writeHead(502, { 'content-type': 'text/plain' });
        res.end(`record: the server did not answer: ${e.message}`);
        write({ ...entry, status: 502, failed: e.message });
      });
      out.end(body);
    });
  });
  return new Promise((resolve, reject) => {
    server.once('error', reject);
    server.listen(listen, '127.0.0.1', () => {
      resolve({
        port: server.address().port,
        close: () => new Promise((done) => {
          server.close(() => done());
          server.closeAllConnections();
        }),
      });
    });
  });
}

/// A `write` for [`record`] that appends each exchange to a file as a line
/// of JSON (the file is emptied first).
export function toFile(path) {
  writeFileSync(path, '');
  return (entry) => appendFileSync(path, `${JSON.stringify(entry)}\n`);
}

if (process.argv[1] === fileURLToPath(import.meta.url)) {
  const args = process.argv.slice(2);
  const value = (name) => (args.includes(name) ? args[args.indexOf(name) + 1] : undefined);
  const [to, out] = [value('--to'), value('--out')];
  if (!to || !out) {
    console.error('usage: node tools/clients/record.mjs --to http://127.0.0.1:<port> --out <file.jsonl> [--listen <port>]');
    process.exit(1);
  }
  const proxy = await record({ to, listen: Number(value('--listen') ?? 0), write: toFile(out) });
  console.log(`recording: point the client at http://127.0.0.1:${proxy.port} (requests go on to ${to}, and are written to ${out})`);
}
