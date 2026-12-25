// End-to-end checks of the built Worker against fake-bmkg.mjs. Started by `test.sh live`, takes about 7 minutes.
import { spawn } from 'node:child_process';
import { readFileSync } from 'node:fs';

const API = 'http://127.0.0.1:8790';
const BMKG = 'http://127.0.0.1:9900';
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
let failed = 0;
const check = (name, ok, note = '') => { console.log(ok ? '  ok  ' : ' FAIL ', name, note); if (!ok) failed += 1; };
const get = async (path) => {
  const t = Date.now();
  const res = await fetch(API + path);
  return { status: res.status, cache: res.headers.get('cache-control'), body: await res.json(), ms: Date.now() - t };
};
const put = (name, value) => fetch(`${BMKG}/${name}`, { method: 'PUT', body: typeof value === 'string' ? value : JSON.stringify(value) });
const mode = (name) => fetch(`${BMKG}/mode/${name}`);
const requests = async () => (await fetch(`${BMKG}/requests`)).json();

let worker;
async function start() {
  worker = spawn('npx', ['wrangler', 'dev', '--ip', '127.0.0.1', '--port', '8790', '--persist-to', '/tmp/fake-state',
    '--show-interactive-dev-session=false'], { stdio: ['ignore', 'pipe', 'pipe'], detached: true });
  let log = '';
  for (const stream of [worker.stdout, worker.stderr]) stream.on('data', (d) => { log += d; });
  for (let i = 0; i < 300; i += 1) {
    await sleep(1000);
    if (await fetch(`${API}/v1/health`).then((r) => r.ok, () => false)) return;
  }
  throw new Error(`the Worker did not start:\n${log.slice(-3000)}`);
}
async function stop() {
  try { process.kill(-worker.pid, 'SIGKILL'); } catch { /* it has ended by itself, and its log says why */ }
  await sleep(1500);
}

/** A live client that remembers its messages. */
function live() {
  const ws = new WebSocket(`${API.replace('http', 'ws')}/v1/live`);
  const client = { ws, messages: [], closed: null };
  ws.onmessage = (e) => client.messages.push(e.data === 'pong' ? 'pong' : { ...JSON.parse(e.data), at: Date.now() });
  ws.onclose = (e) => { client.closed = e.code; };
  ws.onerror = () => {};
  client.next = async (match, seconds = 20) => {
    for (const end = Date.now() + seconds * 1000; Date.now() < end; await sleep(20)) {
      const hit = client.messages.find(match);
      if (hit) return hit;
    }
    return null;
  };
  return client;
}

const utc = (ms) => new Date(ms).toISOString().slice(0, 23).replace('T', ' ');
const feature = (id, minutesAgo, mag, more = {}) => ({
  type: 'Feature',
  properties: { id, time: utc(Date.now() - minutesAgo * 60e3), mag: String(mag), place: 'Banda Sea', fase: '12', status: 'A', depth: '10.000000', ...more },
  geometry: { type: 'Point', coordinates: ['129.1', '-7.3', 1] },
});
const collection = (features) => ({ type: 'FeatureCollection', features });

// fake-bmkg.mjs starts at the same time
while (!await requests().then(() => true, () => false)) await sleep(200);

// The saved week, moved so that its newest quake is an hour old: the samples must not go stale.
const week = JSON.parse(readFileSync(new URL('../samples/gempaQL.json', import.meta.url)));
const parse = (f) => Date.parse(`${f.properties.time.replace(' ', 'T')}Z`);
const shift = Date.now() - 3600e3 - Math.max(...week.features.map(parse));
for (const f of week.features) f.properties.time = utc(parse(f) + shift);
await put('gempaQL.json', week);
await put('lastQL.json', collection([week.features.reduce((a, b) => (parse(a) > parse(b) ? a : b))]));
// a history counts only when its times are those of the quake
const history = readFileSync(new URL('../samples/history.bmg2026yrvr.txt', import.meta.url), 'utf8');
await put('history.bmg2026yrvr.txt', history.replace(/^\d{4}-\d\d-\d\d \d\d:\d\d:\d\d/gm, (at) => utc(Date.parse(`${at.replace(' ', 'T')}Z`) + shift).slice(0, 19)));

try {
  console.log('start and list');
  await start();
  const first = await get('/v1/quakes');
  check('the week is served', first.body.quakes.length > 1000, `${first.body.quakes.length} quakes`);

  const early = await get('/v1/station-history');
  check('the station history is not empty while it fills', early.status === 503 || early.body.quakes.length > 0, String(early.status));

  console.log('new and revised quakes');
  const page = live();
  const hello = await page.next((m) => m.type === 'hello');
  check('hello comes first and carries the list\'s seq', page.messages[0] === hello && hello.seq >= first.body.seq);
  const delays = [];
  const ids = ['bmg2027tsta', 'bmg2027tstb', 'bmg2027tstc', 'bmg2027tstd', 'bmg2027tste', 'bmg2027tstf', 'bmg2027tstg', 'bmg2027tsth'];
  let seq = null;
  for (const [i, id] of ids.entries()) {
    await sleep(Math.random() * 5000);
    const t = Date.now();
    await put('lastQL.json', collection([feature(id, 40 - i * 5, 4.4)]));
    const m = await page.next((x) => x.quake?.id === id);
    delays.push(m ? m.at - t : NaN);
    if (seq !== null) check(`${id}: seq grows by one`, m?.seq === seq + 1);
    seq = m?.seq;
  }
  delays.sort((a, b) => a - b);
  check('every new quake arrives within 6 s', delays.every((d) => d < 6000), `delays in ms: ${delays}`);
  await put('lastQL.json', collection([feature('bmg2027tsth', 5, 5.1, { status: 'M' })]));
  const update = await page.next((m) => m.kind === 'update' && m.quake.id === 'bmg2027tsth');
  check('a revision lists what changed', ['mag', 'reviewed'].every((k) => update?.changed.includes(k)), String(update?.changed));
  page.ws.send('ping');
  check('ping is answered', Boolean(await page.next((m) => m === 'pong', 3)));

  console.log('arrival times');
  const arrivals = async (id) => JSON.stringify((await get(`/v1/quakes/${id}/arrivals`)).body);
  const gone = await arrivals('bmg2027tstf');
  check('an address of GFZ that is gone is an error, not "none"', gone.includes('"error"'), gone);
  const struck = Date.parse(page.messages.find((m) => m.quake?.id === 'bmg2027tstc').quake.time);
  const second = (n) => `<time><value>${new Date(struck + n * 1000).toISOString()}</value></time>`;
  await put('fdsnws/event/1/query', `<q:quakeml xmlns="http://quakeml.org/xmlns/bed/1.2" xmlns:q="http://quakeml.org/xmlns/quakeml/1.2"><eventParameters>
    <event publicID="smi:gfz/gfz2027test"><pick publicID="p1">${second(20)}<waveformID networkCode="GE" stationCode="MMRI"/></pick>
    <origin>${second(0)}<arrival><pickID>p1</pickID><phase>P</phase></arrival></origin></event></eventParameters></q:quakeml>`);
  const times = await arrivals('bmg2027tstc');
  check('GFZ has one of a station', times.includes('"found"') && times.includes('"MMRI"'), times);

  console.log('one round of requests for many readers');
  const before = await requests();
  const many = await Promise.all(Array.from({ length: 40 }, () => get('/v1/quakes/bmg2026yrvr')));
  const after = await requests();
  check('40 readers at once get the same answer', many.every((r) => r.status === 200 && r.body.revisions.length === 38 && !r.body.incomplete));
  check('BMKG is asked once', (after['history.bmg2026yrvr.txt'] ?? 0) - (before['history.bmg2026yrvr.txt'] ?? 0) === 1);

  // small, and seconds away from leaving the live list
  const aged = 'bmg2026aged';
  await put('lastQL.json', collection([feature(aged, 8 * 1440 - 0.25, 2.2)]));
  check('a quake almost 8 days old is taken', Boolean(await page.next((m) => m.quake?.id === aged)));

  console.log('withdrawn quake');
  const helloCount = page.messages.filter((m) => m.type === 'hello').length;
  const added = ids.map((id, i) => feature(id, 40 - i * 5, 4.4));
  // listed once, then missing from two versions
  for (const [i, listed] of [added, added.slice(1), added.slice(1)].entries()) {
    await put('gempaQL.json', collection([...week.features, ...listed, feature(`bmg2027fil${'abc'[i]}`, 50, 2)]));
    await sleep(17000);
  }
  check('clients get a fresh hello with a higher seq', page.messages.filter((m) => m.type === 'hello').length === helloCount + 1);
  check('the quake is gone', (await get('/v1/quakes/bmg2027tsta')).status === 404 && (await get('/v1/quakes/bmg2027tstb')).status === 200);

  console.log('small quakes after a week');
  const month = async (query) => (await get(`/v1/quakes?hours=720${query}`)).body;
  const keptSmall = async () => {
    const { quakes, allSince } = await month('');
    const order = quakes.every((q, i) => !i || quakes[i - 1].time >= q.time);
    return quakes.filter((q) => q.id === aged).length === 1 && order && Date.parse(allSince) < Date.now() - 6.9 * 864e5;
  };
  check('it left the live list and is still in the 30 days, once and in order', await keptSmall());
  check('not among the strong ones', !(await month('&minMag=4.5')).quakes.some((q) => q.id === aged));
  const itsPage = await get(`/v1/quakes/${aged}`);
  check('its page opens, and no browser keeps it: BMKG may still change or withdraw it', itsPage.status === 200 && itsPage.cache === 'no-store');

  console.log('station history');
  const history = async (match, seconds) => {
    for (const end = Date.now() + seconds * 1000; Date.now() < end; await sleep(1000)) {
      const { status, body } = await get('/v1/station-history');
      if (status === 200 && match(body)) return body;
    }
    return null;
  };
  const listRequests = async () => Object.entries(await requests()).filter(([name]) => name.includes('stationlist_MMI.txt'));
  // done when a whole round of polls asks for nothing more
  let asked = [];
  for (let i = 0; i < 30; i += 1) {
    const next = await listRequests();
    if (next.length && next.length === asked.length) break;
    asked = next;
    await sleep(12000);
  }
  const past = await history((h) => h.quakes.length === 2, 5);
  check('four lists of one quake count once', past?.quakes[1].time.startsWith('2026-08-14T21:58:24') && past.quakes.length === 2);
  const old = asked.filter(([name]) => name < '202610');
  check('every old id is asked for once', old.length > 20 && old.every(([, n]) => n === 1), `${old.length} old ids, ${asked.length} in all`);
  const wib = new Date(Date.now() - 1800e3 + 7 * 3600e3).toISOString();
  const wibId = wib.slice(0, 19).replace(/\D/g, '');
  const months = 'Januari Februari Maret April Mei Juni Juli Agustus September Oktober November Desember'.split(' ');
  const sample = readFileSync(new URL('../samples/20261208080640_stationlist_MMI.txt', import.meta.url), 'latin1');
  await put(`${wibId}_rev/stationlist_MMI.txt`, sample.replace(/Gempabumi .*? WIB/,
    `Gempabumi ${wib.slice(8, 10)} ${months[wib.slice(5, 7) - 1]} ${wib.slice(0, 4)}, jam ${wib.slice(11, 19)} WIB`));
  const alert = JSON.parse(readFileSync(new URL('../samples/datagempa.json', import.meta.url)));
  Object.assign(alert.info, {
    eventid: wibId, date: `${wib.slice(8, 10)}-${wib.slice(5, 7)}-${wib.slice(2, 4)}`, time: `${wib.slice(11, 19)} WIB`,
    latitude: '8.26 LS', longitude: '116.69 BT', point: { coordinates: '116.69,-8.26' },
  });
  await put('datagempa.json', alert);
  const grown = await history((h) => h.quakes.length === 3, 30);
  const latest = grown?.quakes[0];
  check('a new quake with a list joins', latest?.open === true, JSON.stringify(latest));
  check('open ids can be opened, others cannot', (await Promise.all((grown?.quakes ?? []).map(async (q) =>
    ((await get(`/v1/quakes/${q.id}`)).status === 200) === q.open))).every(Boolean));

  console.log('tsunami');
  const tsunamis = async (known) => {
    const res = await fetch(`${API}/v1/tsunamis`, { headers: known ? { 'If-None-Match': known } : {} });
    const text = await res.text();
    return { status: res.status, etag: res.headers.get('etag'), cache: res.headers.get('cache-control'), text, events: text ? JSON.parse(text).events : [] };
  };
  const quiet = await tsunamis();
  check('five past events, all ended', quiet.events.length === 5 && quiet.events.every((e) => e.state === 'ended' && e.quakeId), quiet.events.map((e) => e.messages.length).join(' '));
  const same = await tsunamis(`W/${quiet.etag}`);
  check('an unchanged list costs no body', quiet.cache === 'no-cache' && same.status === 304 && same.text === '', `${same.status}`);
  const clock = (ms) => new Date(ms + 7 * 3600e3).toISOString().slice(0, 19);
  const digits = (ms) => clock(ms).replace(/\D/g, '');
  const dmy = (ms, sep) => clock(ms).slice(0, 10).split('-').reverse().join(sep);
  const origin = Date.now() - 4 * 60e3;
  const drill = JSON.parse(readFileSync(new URL('../samples/datagempa-tes.json', import.meta.url)));
  const message = (stage, sent, more) => ({ ...drill, status: 'Actual', info: {
    ...drill.info, eventid: digits(sent), subject: `Warning Tsunami ${stage}`, headline: `Peringatan ${stage}`, timesent: `${dmy(sent, '/')} ${clock(sent).slice(11)}WIB`,
    date: dmy(origin, '-').replace(/-20(..)$/, '-$1'), time: `${clock(origin).slice(11)} WIB`, ...more } });
  const about = (sent) => (m) => m.type === 'quake' && m.quake.wibIds.includes(digits(sent)) && (m.kind === 'new' || m.changed.includes('tsunami'));
  await put('datagempa.json', { ...message('PD-1', origin), status: 'TES' });
  await sleep(6000);
  check('a drill changes nothing', (await tsunamis(quiet.etag)).status === 304 && !page.messages.some(about(origin)));
  // the newest-alert file has the message first, here without its zones; the list with the zones follows
  const first1 = origin + 60e3;
  const sentAt = Date.now();
  await put('datagempa.json', message('PD-1', first1, { wzarea: [], obsarea: [] }));
  const warned = await page.next(about(first1));
  const active = await tsunamis(quiet.etag);
  check('PD-1 reaches the page and the list is ready at once', warned?.quake.tsunami?.ended === false && active.events[0]?.state === 'active'
    && active.events[0].id === digits(first1) && active.events[0].quakeId === warned.quake.id, `${warned ? warned.at - sentAt : '-'} ms`);
  const xml = readFileSync(new URL('../samples/last30tsunamievent.xml', import.meta.url), 'utf8');
  const info = message('PD-1', first1).info;
  const zone = (z) => `<wzarea><province>${z.province}</province><district>${z.district}</district><level>${z.level}</level><date>${dmy(origin, '-')}</date><time>10:00:00 WIB</time></wzarea>`;
  const text = ['date', 'time', 'latitude', 'longitude', 'magnitude', 'depth', 'area', 'eventid', 'subject', 'headline', 'timesent'].map((k) => `<${k}>${info[k]}</${k}>`).join('');
  page.messages.length = 0;
  await put('last30tsunamievent.xml', xml.replace('<info>', `<info><point><coordinates>${info.point.coordinates}</coordinates></point>${text}${info.wzarea.map(zone).join('')}</info><info>`));
  const filled = await page.next(about(first1), 40);
  const complete = await tsunamis(active.etag);
  check('zones that come later are announced too', Boolean(filled) && complete.events[0]?.messages.length === 1 && complete.events[0].messages[0].zones.length === 57, String(filled?.changed));
  const last = origin + 120e3;
  await put('datagempa.json', message('PD-4', last, { wzarea: [], obsarea: [] }));
  const over = await page.next(about(last));
  const ended = await tsunamis();
  check('PD-4 ends it', over?.quake.tsunami.ended === true && ended.events[0].state === 'ended' && ended.events[0].messages.length === 2 && ended.events.length === 6);

  console.log('the newest alert is cut off, while the quakes go on');
  await put('datagempa.json', JSON.stringify(message('PD-4', last)).slice(0, 200));
  const blind = await page.next((m) => m.type === 'status' && m.source.state === 'late', 45);
  check('late as well, as we could miss a warning', Boolean(blind), blind ? `${Math.round((blind.at - Date.parse(blind.source.lastOkAt)) / 1000)} s` : '');
  await put('datagempa.json', message('PD-4', last, { wzarea: [], obsarea: [] }));
  check('ok once it can be read again', Boolean(await page.next((m) => m.type === 'status' && m.source.state === 'ok', 12)));
  page.messages.length = 0;

  console.log('BMKG sends rubbish, then nothing, then an error');
  const count = (await get('/v1/quakes')).body.quakes.length;
  await mode('rubbish');
  const late = await page.next((m) => m.type === 'status' && m.source.state === 'late', 45);
  check('late after 30 s without a good answer', Boolean(late), late ? `${Math.round((late.at - Date.parse(late.source.lastOkAt)) / 1000)} s` : '');
  const gfz = async () => (await requests())['fdsnws/event/1/query'];
  const askedGfz = await gfz();
  const page1 = [await arrivals('bmg2027tstd'), await arrivals('bmg2027tstc')];
  check('a page of GFZ that is no answer is an error, not "none"', page1[0].includes('"error"'), page1[0]);
  check('and the times it gave before stay', page1[1] === times && await gfz() === askedGfz + 2, page1[1]);
  await mode('hang');
  await sleep(6000);
  const slow = await get('/v1/quakes');
  check('the list stays, and stays fast, while BMKG hangs', slow.body.quakes.length === count && slow.ms < 500, `${slow.ms} ms`);
  await mode('down');
  const down = await page.next((m) => m.type === 'status' && m.source.state === 'down', 130);
  check('down after 2 min', Boolean(down), down ? `${Math.round((down.at - Date.parse(down.source.lastOkAt)) / 1000)} s` : '');
  const health = await get('/v1/health');
  check('health says so', health.body.ok === false && health.body.source.state === 'down' && health.body.clients === 1);
  const partial = await get('/v1/quakes/bmg2027tstc');
  check('a detail without files says it is incomplete', partial.status === 200 && partial.body.incomplete === true);
  check('GFZ failing is an error, not "none"', (await arrivals('bmg2027tste')).includes('"error"'));
  check('and again the times stay', await arrivals('bmg2027tstc') === times && await gfz() === askedGfz + 4);

  console.log('restart while BMKG is down');
  const kept = (await get('/v1/quakes')).body;
  await stop();
  await start();
  const back = (await get('/v1/quakes')).body;
  check('the same quakes and seq', JSON.stringify(back.quakes) === JSON.stringify(kept.quakes) && back.seq === kept.seq, `${back.quakes.length} quakes, seq ${back.seq}`);
  check('the small quakes of the month too', await keptSmall());
  const keptHistory = await history(() => true, 5);
  check('the same station history', JSON.stringify(keptHistory) === JSON.stringify(grown));
  check('the same tsunami list, and the page\'s copy still holds', (await tsunamis()).text === ended.text && (await tsunamis(ended.etag)).status === 304);
  await mode('ok');
  const again = live();
  check('a client reconnects', Boolean(await again.next((m) => m.type === 'hello')));
  const t = Date.now();
  await put('lastQL.json', collection([feature('bmg2027tstz', 1, 4)]));
  const m = await again.next((x) => x.quake?.id === 'bmg2027tstz');
  check('and hears of the next quake', m?.kind === 'new' && m.seq === back.seq + 1, `${m ? m.at - t : '-'} ms`);

  console.log('abuse');
  again.ws.send('hello?');
  await sleep(1000);
  check('anything but ping closes the socket', again.closed === 1008, String(again.closed));
  const crowd = Array.from({ length: 52 }, live);
  await sleep(4000);
  const inside = crowd.filter((c) => c.messages.length).length;
  check('one address gets at most 50 sockets', inside === 50, `${inside} of 52`);
  crowd.forEach((c) => c.ws.close());
  const burst = await Promise.all(Array.from({ length: 160 }, () => get('/v1/quakes/bmg2027tstc')));
  const refused = burst.filter((r) => r.status === 429);
  check('too many detail requests are refused', refused.length > 0 && refused[0].body.error.code === 'rate_limited', `${refused.length} of 160`);
} finally {
  await stop();
}
console.log(failed ? `${failed} checks failed` : 'all checks passed');
process.exit(failed ? 1 : 0);
