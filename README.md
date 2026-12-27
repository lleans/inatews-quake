# Indonesia quake API

A small API in Rust that reads the public earthquake files of BMKG, Indonesia's meteorology and geophysics agency, and
gives pages one clean list, the details of each quake, and new quakes pushed within seconds. It runs on Cloudflare
Workers, with one Durable Object that asks BMKG on behalf of everyone. The website that uses it is
[`lleans/inatews-web`](https://github.com/lleans/inatews-web).

**Unofficial.** For tsunami warnings and safety advice, follow [BMKG](https://www.bmkg.go.id) and the local authorities.

## Endpoints

Address: `https://api-quake.lleans.dev`. Try them all at [`/docs`](https://api-quake.lleans.dev/docs).

| `GET` | Answer |
|---|---|
| `/v1/quakes?hours=168&minMag=0` | Recent quakes, newest first. `hours` up to 2160 (90 days); small quakes go back 31 days at most |
| `/v1/quakes/{id}` | Everything BMKG published about one quake: alerts, revisions, felt reports, readings, mechanism, pictures. And the seismographs around it, with a flag for public data |
| `/v1/quakes/{id}/arrivals` | Recorded P and S arrival times, from GFZ |
| `/v1/quakes/{id}/picture.png` | A map of the quake with its figures, 1200 x 630, for messages and link previews |
| `/v1/tsunamis` | Tsunami events, with their messages, warned coasts and tide gauges, and the gauges with public data |
| `/v1/stations` | BMKG's seismic stations |
| `/v1/station-history` | How strongly each station shook in past quakes |
| `/v1/health` | Whether BMKG is answering, and when each list of stations was last read |
| `/v1/live` | WebSocket: new and revised quakes as they come |

Times are UTC, distances and depths km. `null` means BMKG has not published the value; the API never guesses.
`HEAD` works wherever `GET` does.
[`static/openapi.yaml`](static/openapi.yaml) describes every field.

```sh
curl 'https://api-quake.lleans.dev/v1/quakes?hours=24&minMag=5'
```

```js
const live = new WebSocket('wss://api-quake.lleans.dev/v1/live')
live.onmessage = ({ data }) => console.log(JSON.parse(data)) // first "hello", then "quake" messages
```

Per address and minute: 300 requests to lists, 120 to details, 60 new live connections. Over that, the answer is `429`.

## Run and test

Everything runs in one Docker container (`quake-api`). Nothing is installed on the host except Docker.
The Rust version of the container, GitHub and Cloudflare is set in `rust-toolchain.toml`.

```sh
./dev.sh        # build and run on http://127.0.0.1:8787; run it again after a change
./test.sh       # format, clippy (native and wasm), unit tests
./test.sh watchdog  # the owner's alerts, against stand-ins for webhooks and the picture host (about 8 minutes)
./test.sh live  # the built Worker against stand-ins for BMKG and the other services: failures, restart, delay (about 8 minutes)
docker exec quake-api tail -f /state/dev.log   # the log
docker stop quake-api                          # stop
```

Data is kept in the volume `quake-api-state`, so it survives restarts.

## How it works

- **One Durable Object (`src/hub.rs`) does all the work.** It polls BMKG, keeps the list, builds details and holds the
  WebSockets. The Worker in front (`src/lib.rs`) only checks the address, the id and the rate limit, so the Free plan's
  10 ms CPU limit for Workers is never on the path of a heavy answer.
- **Polling** (`src/schedule.rs`). While a page is connected: BMKG's newest quake and newest alert every 5 s, the 7-day
  list every 15 s, the alert lists every 30 s. With nobody connected: every 20 s, 1 min and 2 min; every 10 s, 30 s and 1 min when the
  owner has an alert on. All requests are
  conditional, so an unchanged file is a 304 without a body. The source counts as late after 30 s and as down after
  2 min without a good answer for either of the first two files: without the alerts we could miss a tsunami warning.
  Measured on 2026-12-23: nine changes of the newest-quake file reached a connected client 0.15 to 4.9 s after BMKG
  uploaded them.
- **Merging** (`src/catalog.rs`). A quake from the lists and an alert are the same quake when they are at most 1 minute
  and 150 km apart. An alert that comes before its quake is listed, as a first tsunami warning can, is a quake of its
  own until then. A newer file wins, going by its upload time. Bad, empty or older files change nothing.
- **Withdrawn quakes** are removed when two versions of the 7-day list lack them. That list has reviewed quakes only, so
  a quake it has never had is kept for 6 hours. A list that lost half of its quakes is not believed.
- **Small quakes** (`src/month.rs`). The live list holds every quake for 8 days and those from M4.5, or with an alert,
  for 92. Small ones then move to one stored text per UTC day, kept for 31 days. Only a list request that goes back
  further than 8 days and below M4.5 reads those texts (up to 24 rows), so the live list stays as small as before.
  `allSince` says since when no size is missing. It starts again when the service was off for more than 7 days.
- **Details** (`src/detail.rs`) are read from BMKG on demand and kept 15 s for a quake younger than an hour, 1 min within
  a day, 10 min within a week, then 6 h. The history and the moment tensor come from BMKG's second system, which numbers
  quakes for itself: of 563 histories, 33 were about another quake with the same id. Such files count as not published,
  by the rule of 1 minute and 150 km. A tensor's text names its own time and place, so it is checked without a history
  too. Arrival times come from GFZ, never below M3.8, and are stored. While GFZ fails, the times it gave before stay.
  Only status 204 means that it has none: a 404, or a page that is no QuakeML, is a failure too.
- **Station history** (`src/history.rs`) is how strongly each station shook in past quakes, from BMKG's reviewed station
  lists (`<alert id>_rev/stationlist_MMI.txt`). Ids come from the alerts and from BMKG's catalogue of damaging quakes.
  At most 4 lists are asked for per poll, next to the polling and not on behalf of a request. An id is asked for every
  5 minutes in the first 6 hours, hourly for 2 days, daily for 30 days, then never again. Lists of one quake are joined
  by the same rule as above and the newest upload is used. What was read stays, also after BMKG drops the quake. The
  answer is prepared when something changes and stored. Distances are our own, from the epicentre: BMKG's lists have
  those to the nearest part of the fault for a great quake, and at times those from an earlier position. On 2026-12-23
  the first fill took about 3 minutes: 158 ids, 49 lists, 42 quakes, 544 stations, 1,299 readings, 110 KB (35 KB
  compressed).
- **Tsunamis** (`src/tsunami.rs`) come from the warning messages of files that are polled anyway: BMKG's list of the
  last 30, and the newest alert, which has a message up to 30 s earlier. Messages at most 1 minute and 200 km apart are
  one event. The newest message decides its state: only a closing message (PD-4) ends it, and 24 hours of silence make
  it "unknown". Messages stay when they leave BMKG's list. The answer is made when a message or a quake id changes and
  stored; visitors get that text, or a 304. It is `no-cache` with an ETag, so no cache can hide a new message. Pages are
  told through the quake's `tsunami` field, also when only zones or gauges changed. On 2026-12-23: 5 events, 30
  messages, 358 zones, 157 gauge readings, 76 KB (6 KB compressed).
- **Parsers** (`src/feeds.rs`, `files.rs`, `gfz.rs`, `narrative.rs`, `registry.rs`) do no I/O and are tested with real
  files from `tests/samples`.
- **Pictures** (`src/picture.rs`) are drawn by the Durable Object, from the public-domain coastline and towns in
  `src/picture` (made by `tools/picture-data.py`) and the Inter font. They are kept at [qu.ax](https://qu.ax), a free
  file host, and `/picture.png` leads there. While that host is down or refuses, the API sends the picture itself: the
  last 8 stay in memory, so many readers cause one drawing. Readers can cause at most 60 uploads an hour. In a message,
  our own address ends in `?v=` and a number for what the picture shows, as Discord may keep what it once fetched.
- **The 3 days before** a quake are on its picture as small dots, the older the fainter (the steps are those of the
  website's map). A quake whose days before we do not know in full, or older than 4 weeks, is shown without.
- **The stations on it** are up to ten near the quake: by our own choice and marked so (≈ nearby stations), until BMKG
  publishes its list of those that recorded it. Then they are from that list, without the mark. BMKG rarely does: on 25
  December 2026 its last list was from 8 December. The newest 14, as they are now, were uploaded 21 to 132 minutes after
  their quake. A station whose place is doubtful is never among them. Where measured heights of a tsunami stand on BMKG's
  map, there are no stations.
- **A tsunami's picture** has no such dots, but shows how high the sea may rise, from the two maps BMKG publishes some 10 s after a
  warning (`src/water.rs` reads them as the website does; `SEAS=<folder> cargo test seas` compares the two), BMKG's
  number of the warning (PD-1, PD-2, ...), and the measured heights once there are any. Without readable maps it is a picture of the
  quake with the warning as its title. BMKG sometimes zooms in so far that the sea runs off its map; then the map of
  another message of the same tsunami goes on where it ends, if there is one that tells the same.
- **The lines on it** are where the first wave is at every half hour, by our own calculation and marked so (≈): from NOAA's
  depths of the sea (ETOPO1, `src/travel/*.png`), BMKG's epicentre and magnitude (`src/travel.rs`, the same steps as the
  website's; `TIMES=<folder> cargo test as_the_website` compares them). They are minutes off BMKG's own lines, and drawn
  only where BMKG's model has the sea rise.

### Lists of stations that renew themselves

No list of stations or gauges is written in the code. Each comes from its source and is read again, so that a new
station appears by itself:

| List | Source | Read | Gives |
|---|---|---|---|
| BMKG's file | `sensor_seismic.json` | daily | stations. BMKG last changed it in February 2022 |
| BMKG's reviewed lists | see "Station history" | with the quakes | new stations and right places, minutes after BMKG has them |
| Registry | ISC, a ZIP of 2.1 MB with 199,471 lines | weekly, a 304 when unchanged | right places and more stations |
| Seismographs | EarthScope: stations, networks, and which had data six days ago (MUSTANG) | weekly | stations around the world with a vertical broadband channel |
| Streams | EarthScope's live server | daily | which of them send data now |
| Gauges | IOC: tide gauges and their sensors, 3 MB | weekly | gauges with public readings |

- **One way for all** (`src/schedule.rs`, `src/hub/lists.rs`). After a poll of BMKG the list that has waited longest is
  asked for, one at a time and next to the polling, so BMKG's news never waits for it. The next turn is booked and
  stored before the request goes out: a day later, or an hour as long as there is no list at all. So a list that fails, or that
  would break the object, comes again then and not at once. What cannot be read, or has less than half as many entries
  as the last one, is not used. EarthScope's stations are used without the names of their networks or the measurements
  too, and then all three are asked for again after a day. When a source fails or is gone for good, the last good list stays.
- **When something is wrong**, the log has one line for each try, such as `Registry: refused, status 429` or
  `Gauges: Unreadable, 512 bytes`, and `lists` in `/v1/health` says how old each list is. `ok` and `source` are about
  BMKG alone and do not change.
- **BMKG's stations** (`src/stations.rs`). None of the three sources has all of them, and each has some in the wrong place. So for
  each station the newest statement counts: BMKG's newest reviewed list with it, then the registry, then the file. An
  entry of the file is as old as its last change, not as the upload: what BMKG moves or adds there later wins, and a line added to the
  file does not bring its old mistakes back. In the registry the same code can be another station, so its place must be
  within 100 km or its name must share a word: SKSI is in Aceh at BMKG and on Sulawesi there. A place that only one of
  BMKG's sources names, more than 80 km from the town in the station's name, is `doubtful`: such a station is never the nearest or the
  first, and the mark goes when BMKG moves it or the registry has it. On 2026-12-26: 732 stations, 411 of them in
  BMKG's file, 2 doubtful.
- **Seismographs around a quake** (`src/seismographs.rs`). A station has public data when it sent some since the quake or in
  the last 30 days. Each quake comes with the 16 nearest of those and up to 3 without that are nearer still, BMKG's
  among them, no two within 25 km. One instrument that is in both lists counts once, as open: BMKG's KAPI is II.KAPI.
  Until it is known which stations there are and which of them send data, a quake comes without them and is marked
  `incomplete`, so that no station is called closed by mistake.
  On 2026-12-26: 2,414 stations, 1,004 with data.
- **Gauges of a tsunami** (`src/gauges.rs`) are those within 3 km of the ones BMKG quotes, and the one nearest to the quake,
  if they sent readings since the quake or in the last 30 days.

### Sources

- Quakes, alerts, tsunami messages, readings and stations: [BMKG](https://www.bmkg.go.id).
- Arrival times: [GFZ](https://geofon.gfz.de).
- Registry: International Seismological Centre (2026), International Seismograph Station Registry (IR),
  https://doi.org/10.31905/EL3FQQ40. Only the ZIP is used: ISC's `robots.txt` keeps programs out of its search page and
  `/fdsnws`.
- Seismographs: [EarthScope](https://www.earthscope.org), and the network named with each of them.
- Tide gauges: Flanders Marine Institute (VLIZ); Intergovernmental Oceanographic Commission (IOC) (2026): Sea level
  station monitoring facility, https://doi.org/10.14284/482.
- Sea depths, for the first wave: Global ETOPO1 terrain data, U.S. National Oceanic and Atmospheric Administration.

## Watchdog: alerts to webhooks

The owner's private part: areas that are watched all the time, also when no page is open. The website shows it at
`/watchdog`. It exists only when the Worker has a secret `WATCHDOG_KEY` of 20 characters or more:

```sh
openssl rand -hex 24   # then Cloudflare dashboard > this Worker > Settings > Variables and Secrets > Add > Secret
```

| With `Authorization: Bearer <key>` | |
|---|---|
| `GET /v1/watchdog` | The alerts, the starting messages, sample values, and how far below a minimum a first value counts |
| `PUT`, `DELETE /v1/watchdog/{id}` | Make, change or remove one: at most 20, each with up to 3 webhooks |
| `POST /v1/watchdog/{id}/test` | Send a recent quake to its webhooks now; with `{"event":"tsunami"}`, as the first warning of BMKG's last tsunami, with a headline that says it is a test |
| `POST /v1/watchdog/preview` | What a message template gives: exactly what the test sends |

- **When** (`src/watch.rs`). BMKG is asked every 10 s while an alert is on, every 5 s while a page is open. A quake is
  told once per alert, when it is at most 30 minutes old and came after the alert was made. BMKG's list can have it
  under two ids: within 10 s and 50 km of a quake that was told it is that quake, unless it is stronger by 1.0 or more,
  which is news in any case. BMKG's first magnitude is
  often a little low, and a better one can take a quarter of an hour. So it counts from 0.1 below the alert's minimum
  (`EARLY`), until BMKG changes what it said of the quake; from then on the minimum counts. An alert can have a maximum
  depth (`maxDepth` in km; left out: any). A quake without a depth counts, and so does one with a tsunami warning in
  force, however deep. A tsunami is followed for a
  day: the first warning, a higher level, the first measurements and a clearly higher one (0.2 m and a quarter more),
  and the end. A warning in force is told however late it comes, also by an alert that is made after it. BMKG does not
  repeat every gauge in every message, so what was measured is all it has listed so far. What is to be sent is stored
  first, so a restart loses nothing; in rare cases that means a message comes twice.
- **Retries.** No answer, 429 and 5xx are tried again after 10 s, 30 s, 2 min and 10 min. Other refusals are final. What
  still waits is dropped when there is newer news of the same tsunami, or when the alert is switched off.
- **At Discord a message stays current** (`src/discord.rs`). When BMKG revises the quake, the message that is there is
  edited; no second one comes, and an edit notifies nobody. That happens only when the message would say something else,
  or when its picture gets the stations of BMKG's list; at most once a minute, for 2 days, and for the last 100 messages.
  BMKG's last magnitude can take that long: of the quakes in its list that were 6 to 12 hours old, 42 % got another one
  later, 10 % of those a day old, and 1 % after two days (two copies of the list, 23 and 25 December 2026). Corrections
  come with that list, in steps of about 10 minutes. New messages go first: while one is due, none is edited. An edit
  that fails has the waits above, and then a try every hour, as Discord allows few edits of a message that is older than
  an hour. A refusal ends it, most often because the message was deleted. Once a quake has a tsunami, its first message
  stays as it is, and all news of the tsunami is a message of its own. A message that opens its own post in a forum
  channel (`thread_name`) is sent, but not edited.
- **Messages** (`src/template.rs`) are JSON with `{{ values }}`, `{% if %}` and `{% for %}`. This is a small language of
  its own that can only read the quake's values: it has no functions, assignments, files or requests, and its length,
  depth, steps and output are limited. If a message fails when it counts, a standard one is sent instead. BMKG's
  headline is cut at 500 characters: it names every gauge, and Telegram takes 1,024 for all of the text.
- **Addresses** of webhooks are secrets. They are stored, never given out again, never logged, https only, and redirects
  are not followed.
- **Not an early warning.** BMKG's first figures come about 2 minutes after a quake, small ones later.

## Does it fit the Free plan?

Limits as published on 2026-12-23. The day below has at least one page connected for all 24 hours.

| Limit per day | Allowed | Used by polling |
|---|---|---|
| Durable Object duration | 13,000 GB-s | 17,280 polls x 0.25 s x 0.128 GB = 553 GB-s, station lists about 11 |
| Durable Object requests | 100,000 | 17,280 alarms |
| Rows written | 100,000 | 17,280 alarms + 1,440 poller states + about 1,500 for the list + about 1,000 for the station history = about 21,200. A day with a tsunami adds about 60, the lists of stations under 20 |
| Rows read | 5,000,000 | under 50,000 (the state is read again when the object wakes) |
| Worker requests | 100,000 | none |

- **With alerts on and no page open**: 8,640 alarms and as many poller states, about 17,300 rows a day, and half the
  duration above. A message or an edit costs about 2 rows and one request, and two requests more when it needs a new
  picture. One poll makes at most 4 edits.
- **Station lists**: about 3 alerts a day, each asked for about 72 + 42 + 28 times in 30 days, is about 430 small
  requests a day. Each round writes 2 rows, and 2 more when the answer changes. The first fill is 40 rounds.
- **Requests per poll**: at most 9 files and 4 station lists of BMKG and one list of another service, which is 3 requests at
  most, of the 50 allowed.
- **Lists of stations**, measured on 26 December 2026 against the real sources, in the local runtime: all five are
  read within 40 s of the first start. A quiet poll takes 95 ms of processor time there, the one that reads the
  seismographs 292 ms, the gauges 160 to 210 ms.
- **Tsunamis** add no request. A changed list takes about 1 ms to read, join and write out (native build; WebAssembly is
  slower), an unchanged one nothing. A message writes 4 rows, and usually arrives twice, in two files.
- A poll waits 0.15 to 0.19 s for BMKG (measured from Indonesia); 0.25 s leaves room. Between polls the object is idle
  with hibernatable sockets, which Cloudflare does not bill. If it were billed all day, it would be 86,400 s x 0.128 GB
  = 11,059 GB-s, which still fits.
- **CPU time and memory**, measured with the built Worker on an M4 laptop on 2026-12-24. Cloudflare's machines are
  probably slower; its dashboard shows the real times under Observability. Passing a request on takes about 2 ms of the
  10 a Worker may use. The Durable Object may use 30 s per request: a poll takes up to 25 ms, a quake's picture 60 ms, a
  tsunami's 210 to 290 ms. Drawing takes 20 MB of the 128. 80 readers of one picture at once, while its host is down,
  took 0.6 s and no more memory.
- **Viewers.** Polling leaves 82,720 Durable Object requests. A visit costs about 5 (list, socket, one quake, its
  arrivals, station history; one more for the tsunami page), so the limit is about 16,500 visits a day. Outgoing
  messages are free. Incoming ones count 1 for 20: a page that sends a ping every 30 s all day costs 144.
- **The limits are for the whole account.** The lightning relay in darma-proxy keeps an outgoing socket open and cannot
  hibernate, so it can use up to 11,059 GB-s a day on its own. With this Worker's 564 that is about 11,600 of 13,000.
  Both fit, but a third such Worker would not. Over a limit, Cloudflare refuses requests until 00:00 UTC.

## Deploy

Cloudflare builds and deploys every push to `main` (Workers Builds, connected to the GitHub repository). Its settings
are in the dashboard, under the Worker's Settings > Build:

- Worker name `inatews-quake`, as in `wrangler.toml`; no root directory and no build command.
- Deploy command `./cloudflare.sh`, as its build machine has no Rust.
- Preview builds off: a preview would be a second poller at BMKG.

No other Worker in the account may use the rate limit ids 72001 to 72004 in `wrangler.toml`. After a deployment, open
`https://api-quake.lleans.dev/v1/health`. `ok` turns true within seconds of the first request.

The first request starts the poller, and it keeps itself running from then on.
