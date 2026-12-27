// Stand-ins for the services with lists of stations and gauges, for fake-bmkg.mjs. They answer with the samples,
// as if those had been saved just now, and fail in their own ways, apart from BMKG.
import { deflateRawSync, inflateRawSync } from 'node:zlib';
import { readFileSync } from 'node:fs';

const SAVED = Date.parse('2026-12-26T10:00:00Z');
const sample = (name) => readFileSync(new URL(`../samples/${name}`, import.meta.url));
const later = (text) => {
  const at = Date.parse(`${text.replace('T', ' ').replaceAll('/', '-').replace('Z', '').replace(' ', 'T')}Z`) + Date.now() - SAVED;
  return new Date(at).toISOString().replace('T', text.includes('T') ? 'T' : ' ').replaceAll('-', text.includes('/') ? '/' : '-').slice(0, 19);
};
const moved = (text) => text.replace(/\d{4}([-/])\d\d\1\d\d[T ]\d\d:\d\d:\d\d/g, later);
const third = (rows) => rows.filter((_, i) => i % 3 === 0);

const zip = sample('station_csv.zip');
const start = 30 + zip.readUInt16LE(26) + zip.readUInt16LE(28);
const registry = inflateRawSync(zip.subarray(start)).toString();

/** By address: its name here, the whole answer, and one with a third of the entries. */
const lists = {
  '/registries/download/station_csv.zip': ['registry', () => zip, () => Buffer.concat([zip.subarray(0, start), deflateRawSync(third(registry.split('\n')).join('\n'))])],
  '/fdsnws/station/1/query?level=station': ['stations', () => sample('earthscope-stations.txt'), () => third(String(sample('earthscope-stations.txt')).split('\n')).join('\n')],
  '/fdsnws/station/1/query?level=network': ['networks', () => sample('earthscope-networks.xml'), () => sample('earthscope-networks.xml')],
  '/mustang/measurements/1/query': ['measured', () => moved(String(sample('earthscope-measured.csv'))), () => third(moved(String(sample('earthscope-measured.csv'))).split('\n')).join('\n')],
  '/streams': ['streams', () => moved(String(sample('earthscope-streams.txt'))), () => third(moved(String(sample('earthscope-streams.txt'))).split('\n')).join('\n')],
  '/service.php?query=stationlist': ['gauges', () => sample('ioc-stations.json'), () => JSON.stringify(third(JSON.parse(sample('ioc-stations.json'))))],
  '/service.php?query=sensorlist': ['sensors', () => moved(String(sample('ioc-sensors.json'))), () => JSON.stringify(third(JSON.parse(moved(String(sample('ioc-sensors.json'))))))],
};

let mode = 'ok';
const asked = {}; // by mode and name; "unchanged" counts apart
const count = (what, name) => { asked[what] ??= {}; asked[what][name] = (asked[what][name] ?? 0) + 1; };

/** Answers a request for a list. False when it is for BMKG. `lists/<mode>` sets how, `lists` tells what was asked for. */
export function answerForLists(req, res) {
  if (req.url === '/lists') { res.end(JSON.stringify(asked)); return true; }
  if (req.url.startsWith('/lists/')) { mode = req.url.slice(7); res.end(); return true; }
  const address = Object.keys(lists).find((known) => req.url.startsWith(known) && (known.includes('?') || req.url.split('?')[0] === known));
  if (!address) return false;
  const [name, whole, part] = lists[address];
  count(mode, name);
  if (!/^earthquake-alert\/1\.0$/.test(req.headers['user-agent'] ?? '')) { res.statusCode = 403; res.end('who?'); return true; }
  if (mode === 'hang') return true;
  if (mode === 'down') { res.statusCode = 503; res.end('<html>unavailable</html>'); return true; }
  if (mode === 'refused') { res.statusCode = 429; res.end('slow down'); return true; }
  if (mode === 'rubbish') { res.setHeader('etag', '"rubbish"'); res.end('<html>maintenance</html>'); return true; }
  if (mode === 'partly' && ['networks', 'measured'].includes(name)) { res.statusCode = 503; res.end(); return true; }
  if (mode === 'empty') { res.end(); return true; }
  const body = Buffer.from(mode === 'third' ? part() : whole());
  if (name === 'registry') {
    const etag = mode === 'third' ? '"third"' : '"ok"';
    res.setHeader('etag', etag);
    if (mode !== 'cut' && req.headers['if-none-match'] === etag) { count('unchanged', name); res.statusCode = 304; res.end(); return true; }
  }
  res.setHeader('content-length', body.length);
  if (mode === 'cut') { res.write(body.subarray(0, body.length / 2)); setTimeout(() => res.destroy(), 100); return true; }
  res.end(body);
  return true;
}
