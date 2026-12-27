// A stand-in for BMKG's bucket and GFZ, for tests/live/check.mjs. Serves tests/samples/ with etags and
// upload times, answers 403 for anything else, and can be told to change files, fail, or hang.
// It is also the webhooks and the picture host of tests/live/watchdog.mjs, and with fake-lists.mjs the other services.
import { createServer } from 'node:http';
import { createHash } from 'node:crypto';
import { readdirSync, readFileSync } from 'node:fs';
import { answerForLists } from './fake-lists.mjs';

const samples = new URL('../samples/', import.meta.url);
const files = new Map();
const set = (name, body, uploaded = Date.now()) => files.set(name, {
  body, etag: `"${createHash('md5').update(body).digest('hex')}"`, version: String(uploaded * 1000),
});
for (const name of ['lastQL.json', 'gempaQL.json', '3mgempaQL.json', 'datagempa.json', 'last30event.xml',
  'last30feltevent.xml', 'last30tsunamievent.xml', 'sensor_seismic.json', 'katalog_gempa.json', 'history.bmg2026yrvr.txt', 'mt.bmg2026yrvr.txt']) {
  set(name, readFileSync(new URL(name, samples)));
}
// what other sources say later than this is news
set('sensor_seismic.json', files.get('sensor_seismic.json').body, Date.parse('2022-02-27T08:12:23Z'));
for (const name of readdirSync(samples).filter((n) => n.endsWith('_stationlist_MMI.txt'))) {
  set(name.replace('_stationlist', '_rev/stationlist'), readFileSync(new URL(name, samples)));
}
let mode = 'ok';
let pictures = 'ok';
let discord = 'ok';
const posts = []; // everything that was sent to a webhook or to the picture host
const messages = new Map(); // at Discord, by id
const requests = {};
const polls = []; // when the newest quake was asked for

/** As Discord does it: only `wait` brings an answer, and an edit keeps what it does not name. */
function atDiscord(method, url, body, res) {
  const answer = (status, value) => { res.statusCode = status; res.setHeader('content-type', 'application/json'); return res.end(JSON.stringify(value)); };
  if (discord === 'broken') return answer(500, { message: '500: Internal Server Error', code: 0 });
  if (discord === 'busy') { res.setHeader('retry-after', '1'); return answer(429, { message: 'You are being rate limited.', retry_after: 1, global: false }); }
  const [webhook, id] = url.pathname.split('/messages/');
  const thread = url.searchParams.get('thread_id');
  if (method === 'POST') {
    const message = { id: String(1320000000000000000n + BigInt(posts.length)), type: 0, webhook, thread, ...JSON.parse(body) };
    messages.set(message.id, message);
    if (url.searchParams.get('wait') === 'true') return answer(200, message);
    res.statusCode = 204;
    return res.end();
  }
  const message = messages.get(id);
  if (message?.webhook !== webhook || message.thread !== thread) return answer(404, { message: 'Unknown Message', code: 10008 });
  return answer(200, Object.assign(message, JSON.parse(body)));
}

createServer(async (req, res) => {
  const name = decodeURIComponent(req.url.slice(1));
  if (req.method === 'PUT') {
    const parts = [];
    for await (const part of req) parts.push(part);
    set(name, Buffer.concat(parts));
    return res.end();
  }
  if (req.method === 'POST' || req.method === 'PATCH') {
    const parts = [];
    for await (const part of req) parts.push(part);
    const body = Buffer.concat(parts);
    const tries = posts.filter((p) => p.name === name).length;
    posts.push({ name, at: Date.now(), type: req.headers['content-type'], bytes: body.length, body: name === 'upload' ? /filename="(.*?)"/.exec(body.toString('latin1'))?.[1] : body.toString() });
    if (name === 'upload') {
      if (!req.headers['user-agent']) { res.statusCode = 403; return res.end('who?'); }
      if (pictures === 'down') { res.statusCode = 500; return res.end('no'); }
      if (pictures === 'hang') return undefined;
      const png = body.indexOf(Buffer.from('89504e470d0a1a0a', 'hex')) > 0 && body.includes('name="files[]"; filename="') && body.includes('name="expiry"\r\n\r\n-1\r\n');
      return res.end(JSON.stringify({ success: png, files: png ? [{ url: `https://qu.ax/pic${posts.length}` }] : [] }));
    }
    if (name.startsWith('api/webhooks/')) return atDiscord(req.method, new URL(req.url, 'http://fake'), body.toString(), res);
    if (name === 'hook/moves') { res.statusCode = 302; res.setHeader('location', '/hook/elsewhere'); return res.end(); }
    res.statusCode = name === 'hook/gone' ? 404 : name.startsWith('hook/shaky') && !tries ? 503 : 204;
    return res.end();
  }
  if (name.startsWith('dc/pic')) { res.setHeader('content-type', pictures === 'page' ? 'text/html' : 'image/png'); return res.end(); }
  if (name.startsWith('pictures/')) { pictures = name.slice(9); return res.end(); }
  if (name === 'posts') return res.end(JSON.stringify(posts));
  if (name.startsWith('discord/')) { discord = name.slice(8); return res.end(); }
  if (name === 'messages') return res.end(JSON.stringify([...messages.values()]));
  if (name.startsWith('messages/delete/')) { messages.delete(name.slice(16)); return res.end(); }
  if (name.startsWith('mode/')) { mode = name.slice(5); return res.end(); }
  if (answerForLists(req, res)) return undefined;
  if (name === 'requests') return res.end(JSON.stringify(requests));
  if (name === 'polls') return res.end(JSON.stringify(polls));
  if (name === 'lastQL.json') polls.push(Date.now());
  requests[name.split('?')[0]] = (requests[name.split('?')[0]] ?? 0) + 1;
  if (mode === 'hang') return undefined;
  if (mode === 'down') { res.statusCode = 503; return res.end('<html>unavailable</html>'); }
  if (mode === 'rubbish') { res.setHeader('etag', '"rubbish"'); return res.end('<html>maintenance</html>'); }
  const file = files.get(name) ?? files.get(name.split('?')[0]);
  if (!file) { res.statusCode = name.startsWith('fdsnws/') ? 404 : 403; return res.end('<Error><Code>AccessDenied</Code></Error>'); }
  res.setHeader('etag', file.etag);
  res.setHeader('x-goog-generation', file.version);
  if (req.headers['if-none-match'] === file.etag) { res.statusCode = 304; return res.end(); }
  res.setHeader('content-length', file.body.length);
  return res.end(req.method === 'HEAD' ? undefined : file.body);
}).listen(Number(process.env.PORT ?? 9900), '127.0.0.1');
