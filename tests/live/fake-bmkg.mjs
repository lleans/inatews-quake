// A stand-in for BMKG's bucket and GFZ, for tests/live/check.mjs. Serves tests/samples/ with etags and
// upload times, answers 403 for anything else, and can be told to change files, fail, or hang.
// It is also the webhooks and the picture host of tests/live/watchdog.mjs.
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
let pictures = 'ok';
const posts = []; // everything that was sent to a webhook or to the picture host
const requests = {};

createServer(async (req, res) => {
  const name = decodeURIComponent(req.url.slice(1));
  if (req.method === 'PUT') {
    const parts = [];
    for await (const part of req) parts.push(part);
    set(name, Buffer.concat(parts));
    return res.end();
  }
  if (req.method === 'POST') {
    const parts = [];
    for await (const part of req) parts.push(part);
    const body = Buffer.concat(parts);
    const tries = posts.filter((p) => p.name === name).length;
    posts.push({ name, at: Date.now(), type: req.headers['content-type'], bytes: body.length, body: name === 'upload' ? '' : body.toString() });
    if (name === 'upload') {
      if (!req.headers['user-agent']) { res.statusCode = 403; return res.end('who?'); }
      if (pictures === 'down') { res.statusCode = 500; return res.end('no'); }
      if (pictures === 'hang') return undefined;
      const png = body.indexOf(Buffer.from('89504e470d0a1a0a', 'hex')) > 0 && body.includes('name="files[]"; filename="') && body.includes('name="expiry"\r\n\r\n-1\r\n');
      return res.end(JSON.stringify({ success: png, files: png ? [{ url: `https://qu.ax/pic${posts.length}` }] : [] }));
    }
    if (name === 'hook/moves') { res.statusCode = 302; res.setHeader('location', '/hook/elsewhere'); return res.end(); }
    res.statusCode = name === 'hook/gone' ? 404 : name.startsWith('hook/shaky') && !tries ? 503 : 204;
    return res.end();
  }
  if (name.startsWith('dc/pic')) { res.setHeader('content-type', pictures === 'page' ? 'text/html' : 'image/png'); return res.end(); }
  if (name.startsWith('pictures/')) { pictures = name.slice(9); return res.end(); }
  if (name === 'posts') return res.end(JSON.stringify(posts));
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
}).listen(Number(process.env.PORT ?? 9900), '127.0.0.1');
