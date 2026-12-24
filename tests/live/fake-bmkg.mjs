// A stand-in for BMKG's bucket and GFZ, for tests/live/check.mjs. Serves tests/samples/ with etags and
// upload times, answers 403 for anything else, and can be told to change files, fail, or hang.
import { createServer } from 'node:http';
import { createHash } from 'node:crypto';
import { readdirSync, readFileSync } from 'node:fs';

const samples = new URL('../samples/', import.meta.url);
const files = new Map();
const set = (name, body) => files.set(name, {
  body, etag: `"${createHash('md5').update(body).digest('hex')}"`, version: String(Date.now() * 1000),
});
for (const name of ['lastQL.json', 'gempaQL.json', '3mgempaQL.json', 'datagempa.json', 'last30event.xml',
  'last30feltevent.xml', 'last30tsunamievent.xml', 'sensor_seismic.json', 'katalog_gempa.json', 'history.bmg2026yrvr.txt', 'mt.bmg2026yrvr.txt']) {
  set(name, readFileSync(new URL(name, samples)));
}
for (const name of readdirSync(samples).filter((n) => n.endsWith('_stationlist_MMI.txt'))) {
  set(name.replace('_stationlist', '_rev/stationlist'), readFileSync(new URL(name, samples)));
}
let mode = 'ok';
const requests = {};

createServer(async (req, res) => {
  const name = decodeURIComponent(req.url.slice(1));
  if (req.method === 'PUT') {
    const parts = [];
    for await (const part of req) parts.push(part);
    set(name, Buffer.concat(parts));
    return res.end();
  }
  if (name.startsWith('mode/')) { mode = name.slice(5); return res.end(); }
  if (name === 'requests') return res.end(JSON.stringify(requests));
  requests[name.split('?')[0]] = (requests[name.split('?')[0]] ?? 0) + 1;
  if (mode === 'hang') return undefined;
  if (mode === 'down') { res.statusCode = 503; return res.end('<html>unavailable</html>'); }
  if (mode === 'rubbish') { res.setHeader('etag', '"rubbish"'); return res.end('<html>maintenance</html>'); }
  const file = files.get(name);
  if (!file) { res.statusCode = 403; return res.end('<Error><Code>AccessDenied</Code></Error>'); }
  res.setHeader('etag', file.etag);
  res.setHeader('x-goog-generation', file.version);
  if (req.headers['if-none-match'] === file.etag) { res.statusCode = 304; return res.end(); }
  res.setHeader('content-length', file.body.length);
  return res.end(req.method === 'HEAD' ? undefined : file.body);
}).listen(9900, '127.0.0.1');
