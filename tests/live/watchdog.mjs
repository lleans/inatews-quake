// The owner's alerts in the built Worker, against fake-bmkg.mjs. Started by `test.sh watchdog`.
import { spawn } from 'node:child_process';
import { readFileSync } from 'node:fs';
import { connect } from 'node:net';

const API = 'http://127.0.0.1:8791';
const FAKE = 'http://127.0.0.1:9901';
const KEY = 'only-for-this-test-0123456789';
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
let failed = 0;
const check = (name, ok, note = '') => { console.log(ok ? '  ok  ' : ' FAIL ', name, note); if (!ok) failed += 1; };
const ask = async (method, path, body, key = KEY) => {
  const t = Date.now();
  const res = await fetch(API + path, {
    method, redirect: 'manual', headers: key ? { Authorization: `Bearer ${key}` } : {}, body: body && JSON.stringify(body),
  });
  const bytes = Buffer.from(await res.arrayBuffer());
  let json = null;
  try { json = JSON.parse(bytes); } catch { /* a picture */ }
  return { status: res.status, headers: res.headers, bytes, json, text: bytes.toString(), ms: Date.now() - t };
};
/** All that comes back for HEAD. fetch would hide a body. */
const head = (path) => new Promise((resolve) => {
  let all = '';
  const socket = connect(new URL(API).port, '127.0.0.1');
  socket.on('data', (d) => { all += d; }).on('close', () => resolve(all));
  socket.write(`HEAD ${path} HTTP/1.1\r\nHost: api\r\nAuthorization: Bearer ${KEY}\r\nConnection: close\r\n\r\n`);
});
const put = (name, value) => fetch(`${FAKE}/${name}`, { method: 'PUT', body: Buffer.isBuffer(value) ? value : JSON.stringify(value) });
const posts = async (name) => (await (await fetch(`${FAKE}/posts`)).json()).filter((p) => p.name === name);
/** The messages that one of Discord's webhooks has made, as they are now, and all attempts to edit one. */
const atDiscord = async (n) => (await (await fetch(`${FAKE}/messages`)).json()).filter((m) => m.webhook === `/api/webhooks/${n}/secret-${n}`);
const edits = async (message) => (await (await fetch(`${FAKE}/posts`)).json()).filter((p) => p.name.includes(`/messages/${message?.id}`));
const until = async (test, seconds) => {
  for (const end = Date.now() + seconds * 1000; Date.now() < end; await sleep(200)) if (await test()) return true;
  return false;
};

let worker;
let log = '';
async function start() {
  worker = spawn('npx', ['wrangler', 'dev', '--ip', '127.0.0.1', '--port', '8791', '--persist-to', '/tmp/watchdog-state',
    '--var', `WATCHDOG_KEY:${KEY}`, '--show-interactive-dev-session=false'], { stdio: ['ignore', 'pipe', 'pipe'], detached: true });
  for (const stream of [worker.stdout, worker.stderr]) stream.on('data', (d) => { log += d; });
  for (let i = 0; i < 500; i += 1) {
    await sleep(1000);
    if (await fetch(`${API}/v1/health`).then((r) => r.ok, () => false)) return;
  }
  throw new Error(`the Worker did not start:\n${log.slice(-3000)}`);
}
async function stop() {
  try { process.kill(-worker.pid, 'SIGKILL'); } catch { /* it has ended by itself, and its log says why */ }
  await sleep(1500);
}

const utc = (ms) => new Date(ms).toISOString().slice(0, 23).replace('T', ' ');
const entry = (id, mag, lon = '129.1', minutesAgo = 2, depth = 10) => ({
  type: 'Feature',
  properties: { id, time: utc(Date.now() - minutesAgo * 60e3), mag: String(mag), place: 'Banda Sea', fase: '12', status: 'A', depth: depth.toFixed(6) },
  geometry: { type: 'Point', coordinates: [lon, '-7.3', 1] },
});
const newest = (...features) => put('lastQL.json', { type: 'FeatureCollection', features });
const quake = (...one) => newest(entry(...one));

// BMKG's messages about a tsunami, as its newest alert. The maps are those of 15 August 2026, off Flores.
const wib = (ms) => new Date(ms + 7 * 3600e3).toISOString();
const struck = Date.now();
async function warning(stage, { level, height, maps, at: place = '121.39,-8.41', area = '30 km TimurLaut MBAY-NAGEKEO-NTT', time = struck } = {}) {
  const [now, at] = [wib(Date.now()), wib(time)];
  const id = now.slice(0, 19).replace(/\D/g, '');
  const [day, clock] = [`${at.slice(8, 10)}-${at.slice(5, 7)}-${at.slice(0, 4)}`, `${at.slice(11, 19)} WIB`];
  await put('datagempa.json', { status: 'Actual', info: {
    event: 'Gempabumi', date: `${day.slice(0, 6)}${day.slice(8)}`, time: clock, point: { coordinates: place }, magnitude: '7.7', depth: '15 Km',
    area, eventid: id, subject: `Warning Tsunami ${stage}`, headline: stage === 'PD-4' ? 'dinyatakan telah berakhir' : `Peringatan ${stage}`,
    timesent: `${now.slice(8, 10)}/${now.slice(5, 7)}/${now.slice(0, 4)} ${now.slice(11, 19)}WIB`, ttmap: `${id}.tt.png`, sshmap: `${id}.ssh.png`,
    wzarea: level ? [{ province: 'NTT', district: 'ENDE', level, date: day, time: clock }] : [],
    obsarea: height ? [{ location: 'MAUROLE-ENDE', loclatitude: '-8.52', loclongitude: '121.85', height, date: day, time: clock }] : [],
  } });
  if (maps) await draw(id, maps);
  return id;
}
async function draw(id, maps) {
  for (const kind of ['tt', 'ssh']) await put(`${id}.${kind}.png`, readFileSync(new URL(`../samples/${maps}.${kind}.png`, import.meta.url)));
}

/** BMKG's alert about a quake of its list, and the stations that recorded it. */
async function list(id, lon) {
  const { time } = (await ask('GET', `/v1/quakes/${id}`, null, '')).json.quake;
  const at = wib(Date.parse(time));
  const [day, clock, wibId] = [at.slice(0, 10).split('-').reverse(), at.slice(11, 19), at.slice(0, 19).replace(/\D/g, '')];
  const months = 'Januari Februari Maret April Mei Juni Juli Agustus September Oktober November Desember'.split(' ');
  const sample = readFileSync(new URL('../samples/20261208080640_stationlist_MMI.txt', import.meta.url), 'latin1');
  const heading = `Gempabumi ${day[0]} ${months[day[1] - 1]} ${day[2]}, jam ${clock} WIB, Mag:5.2, Lat:7.3`;
  await put(`${wibId}_rev/stationlist_MMI.txt`, Buffer.from(sample.replace(/Gempabumi .*? WIB, Mag:5\.3, Lat:8\.26/, heading), 'latin1'));
  const alert = JSON.parse(readFileSync(new URL('../samples/datagempa.json', import.meta.url)));
  Object.assign(alert.info, { eventid: wibId, date: `${day[0]}-${day[1]}-${day[2].slice(2)}`, time: `${clock} WIB`, latitude: '7.3 LS', longitude: `${lon} BT`, point: { coordinates: `${lon},-7.3` } });
  await put('datagempa.json', alert);
  await until(async () => (await ask('GET', `/v1/quakes/${id}`, null, '')).json.quake.wibIds.includes(wibId), 30);
}

while (!await fetch(`${FAKE}/posts`).then(() => true, () => false)) await sleep(200);
const week = JSON.parse(readFileSync(new URL('../samples/gempaQL.json', import.meta.url)));
const parse = (f) => Date.parse(`${f.properties.time.replace(' ', 'T')}Z`);
const shift = Date.now() - 3 * 3600e3 - Math.max(...week.features.map(parse));
for (const f of week.features) f.properties.time = utc(parse(f) + shift);
await put('gempaQL.json', week);
await quake('bmg2027wold', 5.5, '129.1', 5); // before the alert exists

try {
  await start();
  console.log('the key');
  const doors = await Promise.all([ask('GET', '/v1/watchdog', null, ''), ask('GET', '/v1/watchdog', null, `${KEY}0`),
    ask('PUT', '/v1/watchdog/alert001', {}, 'x'), ask('POST', '/v1/watchdog/preview', {}, ''), ask('DELETE', '/v1/watchdog/alert001', null, '')]);
  check('nothing opens without it', doors.every((d) => d.status === 401), doors.map((d) => d.status).join(' '));
  check('the public part stays read-only', (await ask('PUT', '/v1/quakes')).status === 405 && (await ask('POST', '/v1/watchdog')).status === 405);
  const flight = await ask('OPTIONS', '/v1/watchdog/alert001', null, '');
  const plain = await ask('OPTIONS', '/v1/quakes', null, '');
  check('browsers may send it, there only', flight.headers.get('access-control-allow-methods').includes('PUT')
    && flight.headers.get('access-control-allow-headers').includes('Authorization') && !plain.headers.get('access-control-allow-methods').includes('PUT'));
  const heads = await Promise.all(['/v1/quakes', '/v1/watchdog'].map(async (path) => [await ask('GET', path), await head(path)]));
  check('HEAD answers like GET, without the body', plain.headers.get('access-control-allow-methods').includes('HEAD') && heads.every(([get, bare]) =>
    bare.startsWith(`HTTP/1.1 ${get.status} `) && bare.toLowerCase().includes(`content-type: ${get.headers.get('content-type')}`) && bare.endsWith('\r\n\r\n')),
  heads.map(([get, bare]) => `${get.status}, ${get.bytes.length} bytes and ${bare.length - bare.indexOf('\r\n\r\n') - 4}`).join(' | '));
  const empty = await ask('GET', '/v1/watchdog');
  check('no alerts yet, but presets and a sample', empty.json.alerts.length === 0 && empty.json.presets.length === 4 && typeof empty.json.sample.mag === 'number'
    && typeof empty.json.early === 'number');

  console.log('the editor');
  const preview = async (template, event = 'quake', name) => (await ask('POST', '/v1/watchdog/preview', { template, event, name })).json;
  const shown = await Promise.all(empty.json.presets.flatMap((p) => ['quake', 'tsunami'].map((e) => preview(p.text, e))));
  check('every preset gives valid JSON', shown.every((s) => s.ok && JSON.parse(s.message)));
  const wrong = await preview('{\n  "a": "{{ nothing }}"\n}');
  check('a mistake is told with its line', wrong.ok === false && wrong.line === 2, `${wrong.line}: ${wrong.message}`);
  const code = await Promise.all(['{{ constructor }}', '{{ mag.constructor("x")() }}', '{% include "/etc/passwd" %}', '{{ env.WATCHDOG_KEY }}', '{% set a = 1 %}', '{{ fetch("https://x.y") }}'].map((t) => preview(t)));
  check('it is no programming language', code.every((c) => c.ok === false), code.map((c) => c.message).join(' | '));
  const deep = `${'{% for a in felt %}'.repeat(8)}x${'{% endfor %}'.repeat(8)}`;
  const t0 = Date.now();
  await preview(deep);
  check('loops in loops end quickly', Date.now() - t0 < 500, `${Date.now() - t0} ms`);

  console.log('an alert');
  const mine = '{ "alert": "{{ alert }}", "text": {{ place | json }}, "mag": {{ mag }}, "event": "{{ event }}", "picture": "{{ picture }}", "url": "{{ url }}", "warning": "{% if tsunami %}{{ tsunami.headline }}{% endif %}", "felt": [{% for f in felt %}"{{ f.place }}"{% if not loop.last %},{% endif %}{% endfor %}] }';
  const hook = (id, name, template = mine) => ({ id: `hook000${id}`, address: `https://hook.test/hook/${name}`, template });
  const alert = (hooks, more = {}) => ({ name: 'Banda', area: { kind: 'box', west: 125, south: -10, east: 132, north: -4 }, minMag: 4, maxDepth: 100, on: true, hooks, ...more });
  const save = (body, id = 'alert001') => ask('PUT', `/v1/watchdog/${id}`, body);
  const refused = await Promise.all([alert([1, 2, 3, 4].map((n) => hook(n, 'a'))), alert([]), alert([{ ...hook(1, 'a'), address: 'http://hook.test/a' }]),
    alert([hook(1, 'a', '{% for %}')]), alert([hook(1, 'a', 'not json')]), alert([hook(1, 'a')], { maxDepth: 0 })].map((b) => save(b)));
  check('more than 3 webhooks, none, http, mistakes and a depth of 0 are refused', refused.every((r) => r.status === 422), refused.map((r) => `${r.status} ${r.json.error.message}`).join(' | '));
  const saved = await save(alert([hook(1, 'fine'), hook(2, 'shaky'), hook(3, 'gone')]));
  check('it is stored, and no address comes back', saved.status === 200 && saved.json.alerts.length === 1 && saved.json.alerts[0].maxDepth === 100 && !saved.text.includes('hook.test/hook'), saved.json.alerts?.[0]?.hooks[0].address);
  // a second one for the same area, at Discord
  const discord = (n, query = '') => ({ id: `hook002${n}`, address: `https://discord.com/api/webhooks/${n}/secret-${n}${query}`, template: empty.json.presets.find((p) => p.name === 'Discord').text });
  await save(alert([discord(1), discord(2, '?thread_id=9')]), 'alert002');
  const before = (await (await fetch(`${FAKE}/requests`)).json())['lastQL.json'];
  // meanwhile, three that must not be told
  await quake('bmg2027wfar', 6, '100.1');
  await sleep(15000);
  await newest(entry('bmg2027wlow', 3.7), entry('bmg2027wdep', 6, '129.1', 2, 150));
  await sleep(15000);
  const polls = (await (await fetch(`${FAKE}/requests`)).json())['lastQL.json'] - before;
  await quake('bmg2027wlow', 3.9); // only its first value would have counted from below the minimum
  await sleep(12000);
  check('BMKG is asked every 10 s with nobody watching', polls >= 2 && polls <= 4, `${polls} in 30 s`);
  const known = (await ask('GET', '/v1/quakes', null, '')).json.quakes.map((q) => q.id);
  check('one from before, outside the area, too small or too deep: silent', ['bmg2027wold', 'bmg2027wfar', 'bmg2027wlow', 'bmg2027wdep'].every((id) => known.includes(id))
    && (await posts('hook/fine')).length === 0 && (await posts('upload')).length === 0);

  console.log('a quake');
  const t = Date.now();
  await quake('bmg2027whit', 3.9);
  await until(async () => (await posts('hook/fine')).length, 20);
  const [first] = await posts('hook/fine');
  const got = first ? JSON.parse(first.body) : {};
  check('the message is sent, as its first value is just below the minimum', got.mag === 3.9 && got.text === 'Banda Sea' && got.event === 'quake' && first.type === 'application/json', `${first?.at - t} ms ${first?.body}`);
  check('with a picture at the host, uploaded once for all webhooks', got.picture?.startsWith(`${FAKE}/dc/pic`) && (await posts('upload')).length === 1, `${(await posts('upload'))[0]?.bytes} bytes`);
  const [hit] = await atDiscord(1);
  const [other] = await atDiscord(2);
  const [asks] = (await Promise.all([1, 2].map((n) => posts(`api/webhooks/${n}/secret-${n}?${n === 2 ? 'thread_id=9&' : ''}wait=true`)))).filter((p) => p.length === 1);
  check('Discord is asked for the ids of its messages', asks && [hit, other].every((m) => m?.content === '**M3.9** Banda Sea' && m.embeds[0].image.url === got.picture), hit?.content);
  check('a webhook that failed gets it again', await until(async () => (await posts('hook/shaky')).length === 2, 30));
  await sleep(12000);
  check('one that refused does not', (await posts('hook/gone')).length === 1);
  const state = (await ask('GET', '/v1/watchdog')).json.alerts[0].hooks.map((h) => `${h.last?.ok} ${h.last?.note}`);
  check('the page can say how it went', state.join() === 'true status 204,true status 204,false status 404', state.join());
  await quake('bmg2027whit', 5.6);
  await sleep(12000);
  check('a revision is not sent again', (await posts('hook/fine')).length === 1 && (await atDiscord(1)).length === 1);

  console.log('the picture address');
  const link = await ask('GET', '/v1/quakes/bmg2027whit/picture.png', null, '');
  check('it leads to the host, with a new picture after the revision', link.status === 302 && link.headers.get('location') !== got.picture, `${link.headers.get('location')} ${link.ms} ms`);
  await fetch(`${FAKE}/pictures/down`);
  const own = await ask('GET', '/v1/quakes/bmg2027wfar/picture.png', null, '');
  check('while the host is down we give it ourselves', own.status === 200 && own.headers.get('content-type') === 'image/png' && own.bytes.subarray(1, 4).toString() === 'PNG', `${own.bytes.length} bytes, ${own.ms} ms for drawing it twice`);
  await fetch(`${FAKE}/pictures/page`);
  check('also when its link is no picture', (await ask('GET', '/v1/quakes/bmg2027wfar/picture.png', null, '')).status === 200);
  check('unknown quakes have none', (await ask('GET', '/v1/quakes/bmg2027none/picture.png', null, '')).status === 404);

  console.log('a restart, and a picture host that hangs');
  await fetch(`${FAKE}/pictures/ok`);
  await stop();
  await start();
  await sleep(12000);
  check('the alert is still there and nothing is sent twice', (await ask('GET', '/v1/watchdog')).json.alerts.length === 2 && (await posts('hook/fine')).length === 1);
  await until(async () => (await edits(hit)).length && (await edits(other)).length, 40);
  const [edit] = await edits(hit);
  const current = [...await atDiscord(1), ...await atDiscord(2)];
  check('the messages at Discord say the revision now, a minute after they came', current.length === 2 && edit?.at - first.at > 59000
    && current.every((m) => m.content === '**M5.6** Banda Sea' && m.embeds[0].image.url === link.headers.get('location')), `${edit?.at - first.at} ms ${JSON.stringify(current.map((m) => [m.content, m.embeds[0].image.url]))}`);
  check('no other webhook gets that', (await (await fetch(`${FAKE}/posts`)).json()).filter((p) => p.name.startsWith('hook/')).length === 4, 'fine 1, shaky 2, gone 1');
  await fetch(`${FAKE}/pictures/hang`);
  const t2 = Date.now();
  await quake('bmg2027wtwo', 4.6);
  await until(async () => (await posts('hook/fine')).length === 2, 30);
  const second = (await posts('hook/fine'))[1];
  check('the message does not wait long for it', second && second.at - t2 < 18000 && /^https:\/\/api-quake\.lleans\.dev\/v1\/quakes\/bmg2027wtwo\/picture\.png\?v=[0-9a-f]+$/.test(JSON.parse(second.body).picture), `${second?.at - t2} ms ${second?.body}`);
  await fetch(`${FAKE}/pictures/ok`);

  // Beside the tsunami, edits that fail: this quake is revised while Discord is down and then busy, and the message
  // about the other one is deleted.
  const two = (await atDiscord(1))[1];
  await fetch(`${FAKE}/messages/delete/${hit.id}`);
  await fetch(`${FAKE}/discord/broken`);
  await quake('bmg2027wtwo', 4.9);
  const troubled = (async () => {
    const tries = (n, seconds) => until(async () => (await edits(two)).length >= n, seconds);
    await tries(1, 120);
    await quake('bmg2027whit', 5.7);
    await fetch(`${FAKE}/discord/busy`);
    await tries(2, 60);
    await fetch(`${FAKE}/discord/ok`);
    await tries(3, 90);
  })();

  console.log('a tsunami');
  const news = '{ "news": "{{ tsunami.news }}", "expected": "{{ tsunami.expected }}", "measured": "{{ tsunami.measured }}", "picture": "{{ picture }}" }';
  const guarded = news.replace(/\{\{ (tsunami\.\w+) \}\}/g, '{% if tsunami %}{{ $1 }}{% endif %}');
  check('an alert for it', (await save({ ...alert([{ id: 'hook0009', address: 'https://hook.test/hook/wave', template: guarded }]), name: 'Flores', area: { kind: 'box', west: 118, south: -11, east: 124, north: -6 } }, 'alert009')).status === 200);
  // edits beside this upload pictures too, but those are named by a bmgId
  const uploads = async () => (await posts('upload')).filter((p) => /^\d/.test(p.body)).map((p) => p.bytes);
  const told = async (n) => { await until(async () => (await posts('hook/wave')).length >= n, 32); return (await posts('hook/wave')).map((p) => JSON.parse(p.body))[n - 1] ?? {}; };
  const drawn = (await uploads()).length;
  const t3 = Date.now();
  const pd1 = await warning('PD-1', { level: 'WASPADA' });
  await sleep(9000); // as long as BMKG takes for its maps
  await draw(pd1, '20260815050037');
  const one = await told(1);
  check('the first warning, with BMKG\'s map although that came late', one.news === 'Tsunami warning' && one.expected === 'under 0.5 m' && one.measured === '' && (await uploads())[drawn] > 120000, `${(await posts('hook/wave'))[0]?.at - t3} ms ${JSON.stringify(one)} ${(await uploads()).slice(drawn)} bytes`);
  await warning('PD-2', { level: 'SIAGA', maps: '20260815050954' });
  const next = await told(2);
  check('a higher level', next.news === 'Warning raised' && next.expected === '0.5–3 m' && next.picture !== one.picture && (await uploads())[drawn + 1] > 120000, JSON.stringify(next));
  await warning('PD-3.1', { level: 'SIAGA', height: '0.36', maps: '20260815050954' });
  const three = await told(3);
  check('the first measurement', three.news === 'Measured at the coast' && three.measured === '0.36 m at Maurole-Ende', JSON.stringify(three));
  await warning('PD-3.2', { level: 'SIAGA', height: '0.4', maps: '20260815050954' });
  await sleep(12000);
  check('hardly higher is not told', (await posts('hook/wave')).length === 3);
  await warning('PD-4');
  const last = await told(4);
  check('the end', last.news === 'Warning ended' && last.measured === '0.40 m at Maurole-Ende', JSON.stringify(last));
  await ask('DELETE', '/v1/watchdog/alert009');

  console.log('a map that is cut off'); // those of 10 October 2025, off Mindanao
  const north = (name) => ({ ...alert([{ id: 'hook0010', address: `https://hook.test/hook/${name}`, template: guarded }]), area: { kind: 'box', west: 125, south: 5, east: 129, north: 9 } });
  await save(north('far'), 'alert010');
  const mindanao = { level: 'WASPADA', at: '126.83,7.23', area: '270 km BaratLaut MELONGUANE-SULUT' };
  const wide = await warning('PD-1', { ...mindanao, maps: '20251010085144' });
  const far = async (n) => until(async () => (await posts('hook/far')).length >= n, 32);
  await far(1);
  const asked = async () => (await (await fetch(`${FAKE}/requests`)).json())[`${wide}.ssh.png`];
  const once = await asked();
  const t4 = Date.now();
  await warning('PD-2', { ...mindanao, level: 'SIAGA', maps: '20251010132510' });
  await far(2);
  check('it goes on in the map of the message before', once >= 1 && await asked() === once + 1, `${(await posts('hook/far'))[1]?.at - t4} ms ${(await uploads()).slice(-2)} bytes`);

  console.log('many readers while the picture host is down');
  await fetch(`${FAKE}/pictures/down`);
  const late = await warning('PD-3.1', { ...mindanao, level: 'SIAGA', height: '0.2', maps: '20251010132510' });
  await far(3);
  const page = JSON.parse((await posts('hook/far'))[2].body).picture.slice('https://api-quake.lleans.dev'.length);
  const reads = async () => (await (await fetch(`${FAKE}/requests`)).json())[`${late}.ssh.png`];
  const drawnOnce = await reads();
  const t5 = Date.now();
  const readers = await Promise.all(Array.from({ length: 20 }, () => ask('GET', page, null, '')));
  check('all get the one drawn for the message', readers.every((r) => r.status === 200 && r.bytes.length > 120000 && r.bytes.equals(readers[0].bytes))
    && await reads() === drawnOnce, `${readers.length} in ${Date.now() - t5} ms, its map read ${await reads() - drawnOnce} times more`);
  await fetch(`${FAKE}/pictures/ok`);
  check('and the host gets it once it is back', (await ask('GET', page, null, '')).status === 302 && await reads() === drawnOnce);
  await ask('DELETE', '/v1/watchdog/alert010');

  console.log('edits that fail');
  await troubled;
  const says = async (n, message) => (await atDiscord(n)).find((m) => m.id === message.id)?.content;
  check('they are tried again', (await edits(two)).length === 3 && await says(1, two) === '**M4.9** Banda Sea', `after ${(await edits(two)).map((p, i, all) => p.at - all[0].at).join(', ')} ms`);
  await until(async () => await says(2, other) === '**M5.7** Banda Sea', 90);
  const attempts = (await edits(hit)).length;
  check('for a deleted message none comes again', attempts > 1 && await says(2, other) === '**M5.7** Banda Sea' && (await atDiscord(1)).length === 1, `${attempts} attempts`);
  await quake('bmg2027whit', 5.8); // looked at below
  await sleep(12000);

  console.log('BMKG names the stations that recorded a quake'); // looked at below, a minute after the messages
  const short = (n, more) => ({ ...discord(n), template: `{ "content": "M{{ mag }}"${more} }` });
  const listing = [short(4, ', "embeds": [{ "image": { "url": "{{ picture }}" } }]'), short(5, '')];
  await save({ ...alert(listing), area: { kind: 'box', west: 115, south: -9, east: 118, north: -6 } }, 'alert013');
  await quake('bmg2027wlst', 5.2, '116.69', 10); // older than the tsunami messages above: its alert's id is its time, as theirs is
  await until(async () => (await atDiscord(4)).length && (await atDiscord(5)).length, 30);
  const [[pictured], [bare]] = [await atDiscord(4), await atDiscord(5)];
  await list('bmg2027wlst', '116.69');

  console.log('a message at Discord, and then a warning');
  await save({ ...alert([discord(3)]), area: { kind: 'box', west: 102, south: -9, east: 107, north: -4 } }, 'alert012');
  await quake('bmg2027wsun', 7.1, '104.2');
  await until(async () => (await atDiscord(3)).length, 30);
  const [calm] = await atDiscord(3);
  const t6 = Date.now();
  await quake('bmg2027wsun', 7.4, '104.2');
  await warning('PD-1', { level: 'SIAGA', at: '104.2,-7.3', time: Date.now() - 2 * 60e3 });
  await until(async () => (await atDiscord(3)).length === 2, 40);
  check('the warning is a message of its own', /^\*\*Tsunami warning\*\*.*\*\*M7\.\d\*\* /s.test((await atDiscord(3))[1]?.content), `${Date.now() - t6} ms ${(await atDiscord(3))[1]?.content}`);

  console.log('an alert that is made during a warning, with a webhook that refuses it at first');
  const during = north('during');
  during.hooks.push({ id: 'hook0011', address: 'https://hook.test/hook/shaky-too', template: guarded });
  const heard = async (name) => (await posts(name)).map((p) => JSON.parse(p.body).news).join();
  await save(during, 'alert011');
  await until(async () => (await posts('hook/shaky-too')).length, 5);
  await save(during, 'alert011');
  await warning('PD-4', { ...mindanao, level: null, maps: '20251010132510' });
  await until(async () => (await posts('hook/shaky-too')).length === 2, 32);
  await sleep(12000); // the refused one would come again by now
  check('it hears of it at once, and once', await heard('hook/during') === 'Tsunami warning,Warning ended', await heard('hook/during'));
  check('nothing older comes after the end', await heard('hook/shaky-too') === 'Tsunami warning,Warning ended', await heard('hook/shaky-too'));
  await ask('DELETE', '/v1/watchdog/alert011');

  console.log('changes');
  const renamed = await save(alert([{ id: 'hook0001', template: mine }, hook(4, 'moves')], { name: 'Banda 2' }));
  check('an address left out is kept', renamed.status === 200 && renamed.json.alerts[0].name === 'Banda 2' && renamed.json.alerts[0].hooks.length === 2);
  const tested = await ask('POST', '/v1/watchdog/alert001/test');
  const test = (await posts('hook/fine'))[2]?.body ?? '{}';
  check('the test button sends what the preview shows', tested.status === 200 && test === (await preview(mine, 'quake', 'Banda 2')).message, `${tested.ms} ms ${test}`);
  const wave = await ask('POST', '/v1/watchdog/alert001/test', { event: 'tsunami' });
  const waved = (await posts('hook/fine'))[3]?.body ?? '{}';
  check('also as a tsunami message, marked as a test', wave.status === 200 && waved === (await preview(mine, 'tsunami', 'Banda 2')).message && JSON.parse(waved).event === 'tsunami' && waved.includes('TEST, not a real warning'), waved);
  check('a redirect is not followed', (await posts('hook/moves')).length === 2 && (await posts('hook/elsewhere')).length === 0 && tested.json.alerts[0].hooks[1].last.ok === false, tested.json.alerts?.[0].hooks[1].last.note);
  await sleep(Math.max(0, t6 + 75000 - Date.now()));
  check('and the one before it stays as it was', (await edits(calm)).length === 0 && await says(3, calm) === '**M7.1** Banda Sea' && (await atDiscord(3)).length === 2);
  await until(async () => await says(2, other) === '**M5.8** Banda Sea', 60);
  check('a deleted message is asked for once only', await says(2, other) === '**M5.8** Banda Sea' && (await edits(hit)).length === attempts && (await atDiscord(1)).length === 1);
  await until(async () => (await edits(pictured)).length, 60);
  const [now4, drawings] = [(await atDiscord(4))[0], (await posts('upload')).filter((p) => p.body.startsWith('bmg2027wlst'))];
  check('its picture shows them, in the message that is there', now4.content === 'M5.2' && now4.embeds[0].image.url !== pictured.embeds[0].image.url
    && (await edits(pictured)).length === 1 && drawings.length === 2, `${(await edits(pictured))[0]?.at - drawings[0]?.at} ms, ${drawings.map((p) => p.bytes)} bytes`);
  await sleep(Math.max(0, (await edits(pictured))[0]?.at + 61000 - Date.now()));
  await stop();
  await start();
  await sleep(12000);
  check('it stays so after a restart, and a message without a picture is left alone', (await edits(pictured)).length === 1 && (await edits(bare)).length === 0);
  // more than a minute after the last edit, one file brings a revision and a new quake
  const editedAt = async () => (await edits(other)).at(-1).at;
  await sleep(Math.max(0, await editedAt() + 61000 - Date.now()));
  await newest(entry('bmg2027whit', 5.9), entry('bmg2027wnew', 5.1, '104.9'));
  await until(async () => await says(2, other) === '**M5.9** Banda Sea', 40);
  const [, , fresh] = await posts('api/webhooks/3/secret-3?wait=true');
  const waited = await editedAt() - fresh?.at;
  check('an edit waits until the next poll when there is a new message', await says(2, other) === '**M5.9** Banda Sea' && waited > 4000, `${waited} ms`);
  for (const id of ['alert002', 'alert012', 'alert013']) await ask('DELETE', `/v1/watchdog/${id}`);
  const gone = await ask('DELETE', '/v1/watchdog/alert001');
  await quake('bmg2027wend', 6.1);
  await sleep(22000);
  check('a deleted alert is silent', gone.json.alerts.length === 0 && (await posts('hook/fine')).length === 4);
  check('the log holds no key and no address', !log.replaceAll(/--var.*|env\.WATCHDOG_KEY.*/g, '').includes(KEY) && !log.includes('hook.test') && !log.includes('hook/fine')
    && log.includes('a message was not edited: status 500') && !log.includes('secret-') && !log.includes('api/webhooks'));
} finally {
  await stop();
}
if (failed) console.log(log.split('\n').filter((l) => /error|warn|panic/i.test(l)).slice(-20).join('\n'));
console.log(failed ? `${failed} checks failed` : 'all checks passed');
process.exit(failed ? 1 : 0);
