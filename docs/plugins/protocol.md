# Plugin protocol and manifest reference

Protocol version **1**, manifest version **1**. For a guided introduction, read
[Writing a plugin](writing-a-plugin.md) first.

- [Transport](#transport)
- [Lifecycle](#lifecycle)
- [The manifest (`plugin.json`)](#the-manifest-pluginjson)
- [Methods](#methods)
- [Shared types](#shared-types)
- [Errors](#errors)

## Transport

- The server starts the plugin's `entry` program and writes to its **stdin**; the plugin writes to
  its **stdout**. Each message is one JSON object on one line, UTF-8, ending with `\n`. Do not
  pretty-print.
- Messages follow [JSON-RPC 2.0](https://www.jsonrpc.org/specification):
  - a **request** has `jsonrpc: "2.0"`, an `id`, a `method` and `params`, and must be answered;
  - a **notification** has no `id` and gets no answer;
  - an **answer** repeats the request's `id` and has either `result` or `error`.
- The server may send up to **8 requests** before the first is answered. Answer each with its `id`,
  in any order.
- Field names are camelCase. Unknown fields must be ignored, and optional fields may be missing or
  `null`, so that newer servers and plugins keep working together.
- A message larger than **8 MiB**, or a line on stdout that is not a JSON-RPC message, is a protocol
  error: the server stops the plugin and starts it again.
- **stderr is the plugin's log.** The server copies it into its own log (target `plugin`, field
  `plugin=<name>`), at most 100 lines a second, each cut at 4 KiB. Anything for humans goes there,
  never to stdout.
- When stdin reaches end of file, the server is gone: exit.

## Lifecycle

1. **Start.** The server starts the plugin with its folder as the working directory and a cleared
   environment (see the [sandbox](README.md#what-a-plugin-may-access-sandbox)). Plugins are started
   when the server starts, when an admin enables one, and after their settings change.
2. **`initialize`** is the first request. Answer within **10 seconds**. Answer `ready: false` with a
   `message` when the plugin cannot work yet (for example without an API key): the dashboard shows
   it as *Not configured* with your message, and the server sends it no metadata requests.
3. **Requests.** `metadata.search`, `metadata.get`, `images.list`, `episodes.list` and
   `segments.get` must be answered within **30 seconds**; `tasks.run` has no limit. When the server stops waiting, it sends
   `$/cancelRequest` for that request.
4. **Settings change.** When an admin saves settings, the running plugin gets `configure` with the
   complete new settings. Reject them with error `-32602` to keep the old ones; accept them with
   `{}`. The server then stores them and **restarts** the plugin, which receives them in
   `initialize`. So `configure` only has to check the settings, not apply them.
5. **Stop.** The server sends the `shutdown` request (answer `null`, start no new work), then the
   `exit` notification (exit the process). A plugin still running 5 seconds later gets SIGTERM, and
   SIGKILL at 10 seconds.
6. **Crashes.** If the process exits or its stdout breaks, requests in flight fail and the plugin is
   restarted after 1 s, 5 s, 30 s, then every 5 minutes. Three crashes within 10 minutes mark it
   *Malfunctioned*; an admin can enable it again.

## The manifest (`plugin.json`)

The manifest lives in the plugin's folder. The server reads it when it starts.

```json
{
  "manifestVersion": 1,
  "id": "9b5694ab-0c49-48cb-aab5-700828a1e5ce",
  "name": "TheTVDB",
  "version": "1.0.0",
  "description": "Metadata, images and episode orders from TheTVDB.",
  "author": "jellyfin-rust contributors",
  "license": "GPL-3.0-only",
  "entry": "jellyfin-rust-plugin-tvdb",
  "protocol": 1,
  "image": "logo.png",
  "capabilities": ["metadata", "images", "episodeList", "tasks"],
  "providerName": "TheTVDB",
  "kinds": ["Series", "Season", "Episode", "Movie", "Person"],
  "providerIds": [
    { "key": "Tvdb", "name": "TheTVDB", "kinds": ["Series", "Season", "Episode", "Movie", "Person"] },
    { "key": "TvdbSlug", "name": "TheTVDB slug", "kinds": ["Series", "Movie"] }
  ],
  "displayOrders": [
    { "id": "official", "name": "Aired" },
    { "id": "dvd", "name": "DVD" },
    { "id": "absolute", "name": "Absolute" }
  ],
  "externalUrls": [
    { "kind": "Series", "name": "TheTVDB", "template": "https://www.thetvdb.com/series/{TvdbSlug}" },
    { "kind": "Series", "name": "TheTVDB", "template": "https://www.thetvdb.com/?tab=series&id={Tvdb}" }
  ],
  "tasks": [
    { "key": "CheckForMetadataUpdates", "name": "Check for metadata updates",
      "description": "Refreshes items that changed on TheTVDB since the last run.",
      "defaultIntervalHours": 24 }
  ],
  "settings": [
    { "key": "apiKey", "label": "API key", "type": "secret", "required": true,
      "help": "Your own TheTVDB v4 API key." },
    { "key": "cacheDurationInHours", "label": "Cache time in hours", "type": "number",
      "min": 1, "integer": true, "default": 1 },
    { "key": "originalTitle", "label": "Import original title", "type": "boolean", "default": true }
  ]
}
```

| Field | | Meaning |
| --- | --- | --- |
| `manifestVersion` | optional | `1`, the only version. |
| `id` | **required** | A GUID that identifies the plugin forever. Generate one once (`uuidgen`) and never change it: settings are stored under it. |
| `name` | **required** | Shown in the dashboard. |
| `version` | **required** | Your plugin's version, shown in the dashboard. |
| `description`, `author`, `license` | optional | Shown in the dashboard. |
| `entry` | **required** | The program to start, relative to the plugin's folder. It must stay inside the folder and be executable; scripts need a `#!` line. |
| `protocol` | optional | `1`, the only version. |
| `image` | optional | A `png`, `jpg`, `svg` or `webp` file in the folder, shown as the plugin's logo. |
| `capabilities` | optional | What the plugin implements: `metadata` (`metadata.search` and `metadata.get`), `images` (`images.list`), `episodeList` (`episodes.list`), `tasks` (`tasks.run`), `segments` (`segments.get`; see [Versions](#versions)). |
| `providerName` | optional | The name in provider lists (library options, Identify results). Defaults to `name`. |
| `kinds` | optional | The item kinds the plugin provides for: `Series`, `Season`, `Episode`, `Movie`, `Person`, `BoxSet`. |
| `providerIds` | optional | Provider id keys the plugin understands, with a display name and the kinds they apply to. They are shown in the metadata editor and Identify dialog. |
| `displayOrders` | optional | Episode orders the plugin can list episodes in. `id` is sent back as `displayOrder`; `name` is shown in the series' "Episode order" select. |
| `externalUrls` | optional | Link templates shown on item pages; see below. |
| `tasks` | optional | Scheduled tasks; see [`tasks.run`](#tasksrun). `defaultIntervalHours` (or `null` for "only when run by hand") sets the trigger shown in Dashboard → Scheduled Tasks. The server does not run tasks on their interval yet: admins start them there. |
| `settings` | optional | The settings form; see below. |

The server rejects a manifest (status *Malfunctioned*, reason on the card) when the `id` is not a
GUID, `name` or `version` is empty, `entry` leaves the folder, does not exist or is not executable,
`manifestVersion` or `protocol` is not 1, a setting key is used twice, or a `select`/`multiselect`
setting has no options.

### Settings

Each entry of `settings` is one form field:

| Field | Meaning |
| --- | --- |
| `key` | The key in the settings object the plugin receives. |
| `label` | The field's label. |
| `type` | `text` (string), `secret` (string), `number`, `boolean`, `select` (one of `options`), `multiselect` (an array of `options` values), `list` (an ordered array of strings, one per line in the form). |
| `required` | Saving without a value fails, with the error under the field. |
| `default` | Used while the admin has not set the field. |
| `help` | A line under the field. |
| `group` | A heading; fields with the same group are shown together. |
| `min`, `max`, `integer` | For `number`. |
| `options` | For `select` and `multiselect`: `[{ "value": "…", "label": "…" }]`. |
| `hidden` | Not shown in the form, but its `default` (or stored value) is still sent. Useful for values only tests change, such as a base URL. |

The server validates saved settings against these declarations before the plugin sees them. The
plugin receives the defaults overlaid with the stored values, as one JSON object, in `initialize`
and `configure`. `secret` values are sent to the plugin in plain text but never back to the
browser.

### External links

A template is a URL with `{placeholders}`: any provider id key of the item (`{Tvdb}`, `{Imdb}`,
`{Tmdb}`…), `{displayOrder}`, `{indexNumber}`, `{parentIndexNumber}`, and `{series.<Key>}` for the
series' provider ids on seasons and episodes. Values are URL-encoded. For each kind, the server
shows the first template whose placeholders all have values, so list the most specific first.

## Methods

The examples show one message per block; on the wire each is a single line.

### `initialize`

Server → plugin, request.

```json
{"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
  "protocolVersion": 1,
  "server": {"name": "Jellyfin Rust", "version": "12.4.0"},
  "settings": {"apiKey": "…", "cacheDurationInHours": 1, "originalTitle": true},
  "metadataLanguage": "en",
  "metadataCountry": "US",
  "dataDir": "/path/to/appData/plugin-data/9b5694ab0c4948cbaab5700828a1e5ce"
}}
```

```json
{"jsonrpc": "2.0", "id": 1, "result": {
  "protocolVersion": 1,
  "capabilities": ["metadata", "images", "episodeList", "tasks"],
  "ready": true
}}
```

- `capabilities` may be fewer than the manifest declares (for example when a feature needs a
  setting); the server uses only those in both lists.
- Answer `"protocolVersion": 1`; a plugin that answers another version is stopped.
- Not ready yet: `{"protocolVersion": 1, "capabilities": [], "ready": false, "message": "API key missing"}`.
- `dataDir` is the plugin's private, writable directory (also in `JF_PLUGIN_DATA_DIR`).

### `configure`

Server → plugin, request. The complete new settings, already validated against the manifest.

```json
{"jsonrpc": "2.0", "id": 7, "method": "configure", "params": {"settings": {"apiKey": "new-key", "cacheDurationInHours": 2, "originalTitle": true}}}
```

Accept:

```json
{"jsonrpc": "2.0", "id": 7, "result": {}}
```

Reject, with a message per field (shown under the fields in the form; `_` for the form as a whole):

```json
{"jsonrpc": "2.0", "id": 7, "error": {"code": -32602, "message": "invalid settings", "data": {"fields": {"apiKey": "TheTVDB rejected this key"}}}}
```

### `shutdown` and `exit`

```json
{"jsonrpc": "2.0", "id": 9, "method": "shutdown", "params": null}
```

```json
{"jsonrpc": "2.0", "id": 9, "result": null}
```

```json
{"jsonrpc": "2.0", "method": "exit", "params": null}
```

After `exit`, stop and leave the process.

### `metadata.search`

Server → plugin, request. Used by the Identify dialog. `year` and `providerIds` are present when
the admin filled them in; a plugin may look up by id first.

```json
{"jsonrpc": "2.0", "id": 2, "method": "metadata.search", "params": {
  "kind": "Series", "name": "Example Show", "year": 2001, "providerIds": {}, "language": "en"
}}
```

```json
{"jsonrpc": "2.0", "id": 2, "result": [
  {"name": "Example Show", "productionYear": 2001, "premiereDate": "2001-09-14",
   "overview": "A show made up for this document.",
   "imageUrl": "https://images.example.invalid/example-show.jpg",
   "providerIds": {"Tvdb": "123456"}}
]}
```

### `metadata.get`

Server → plugin, request. Details for one item. `lookup` carries what the server knows (see
[Lookup](#lookup)); seasons and episodes also carry their series.

```json
{"jsonrpc": "2.0", "id": 3, "method": "metadata.get", "params": {
  "kind": "Episode",
  "language": "en",
  "lookup": {
    "name": "Example Show - S01E02",
    "path": "Example Show - S01E02.mkv",
    "indexNumber": 2,
    "parentIndexNumber": 1,
    "providerIds": {},
    "series": {"name": "Example Show", "year": 2001, "providerIds": {"Tvdb": "123456"}, "displayOrder": "official"}
  }
}}
```

```json
{"jsonrpc": "2.0", "id": 3, "result": {"item": {
  "name": "The Second One",
  "overview": "Things happen again.",
  "premiereDate": "2001-09-21",
  "indexNumber": 2,
  "parentIndexNumber": 1,
  "runtimeTicks": 26400000000,
  "communityRating": 7.5,
  "providerIds": {"Tvdb": "654321", "Imdb": "tt0000002"},
  "people": [
    {"name": "Sam Example", "role": "Guest", "type": "GuestStar", "sortOrder": 0, "providerIds": {"Tvdb": "777"}},
    {"name": "Alex Example", "type": "Director"}
  ]
}}}
```

Answer `{"item": null}` when the plugin does not know the item. Every field of the item is
optional; see [ItemMetadata](#itemmetadata). The first provider in the library's order that finds
the item fills the fields; later providers only fill fields that are still empty, and provider ids
from all of them are kept.

### `images.list`

Server → plugin, request. `types` lists the wanted [image types](#image-types); empty means all.

```json
{"jsonrpc": "2.0", "id": 4, "method": "images.list", "params": {
  "kind": "Series", "language": "en", "types": ["Primary", "Backdrop"],
  "lookup": {"name": "Example Show", "year": 2001, "providerIds": {"Tvdb": "123456"}}
}}
```

```json
{"jsonrpc": "2.0", "id": 4, "result": [
  {"type": "Primary", "url": "https://images.example.invalid/poster-1.jpg", "language": "en",
   "width": 680, "height": 1000, "communityRating": 8.1, "voteCount": 12},
  {"type": "Backdrop", "url": "https://images.example.invalid/fanart-1.jpg",
   "width": 1920, "height": 1080}
]}
```

The server downloads the images itself (only public `http`/`https` URLs) and picks, per type, the
best rated in the metadata language, then without a language.

### `episodes.list`

Server → plugin, request. All episodes of a series in a display order, used to offer episode
orders and to show missing episodes. `displayOrder` is one of the manifest's `displayOrders` ids,
or `null` for the plugin's default.

```json
{"jsonrpc": "2.0", "id": 5, "method": "episodes.list", "params": {
  "seriesProviderIds": {"Tvdb": "123456"}, "displayOrder": "dvd", "language": "en"
}}
```

```json
{"jsonrpc": "2.0", "id": 5, "result": {
  "seasons": [0, 1, 2],
  "episodes": [
    {"seasonNumber": 1, "episodeNumber": 1, "name": "The First One", "premiereDate": "2001-09-14",
     "overview": "It begins.", "providerIds": {"Tvdb": "654320"}},
    {"seasonNumber": 0, "episodeNumber": 1, "name": "A Special",
     "airsBeforeSeasonNumber": 2, "airsBeforeEpisodeNumber": 1}
  ],
  "removeAllMissing": false
}}
```

The server creates placeholder ("missing") seasons and episodes for listed ones without a file and
removes placeholders the list no longer contains. `removeAllMissing: true` removes every
placeholder first.

### `tasks.run`

Server → plugin, request. Runs one of the manifest's `tasks` when an admin starts it in
Dashboard → Scheduled Tasks. No time limit: a task runs until it answers, or until the plugin is
stopped (`shutdown`, `exit`).
`lastRunUtc` is when its last successful run started (`null` the first time).

```json
{"jsonrpc": "2.0", "id": 6, "method": "tasks.run", "params": {
  "key": "CheckForMetadataUpdates", "lastRunUtc": "2026-12-01T03:00:00Z", "progressToken": "ab12-6"
}}
```

While it runs, report progress (0 to 100) with the token:

```json
{"jsonrpc": "2.0", "method": "$/progress", "params": {"token": "ab12-6", "percent": 40}}
```

```json
{"jsonrpc": "2.0", "id": 6, "result": {
  "refresh": [{"kind": "Series", "providerIds": {"Tvdb": "123456"}}],
  "message": "1 series changed"
}}
```

The server shows the progress as 0–90 % of the task, then fully refreshes every library item (or
person, for `"kind": "Person"`) whose provider ids match an entry of `refresh`.

### `segments.get`

Server → plugin, request. The media segments (intro, credits, recap, preview, commercial) of an
episode or movie. The server never sends the file: it sends what it knows about the item, its
runtime and its chapters, so a plugin can look the item up in an online database or a list of
its own. Asked after a library scan (in the background) about items the plugin has not answered
for yet, when an item is refreshed, and by the *Media Segment Scan* task (Dashboard → Scheduled
Tasks), for the
`kinds` the plugin declares (`Episode` and `Movie`). A library can turn the plugin off in its
`DisabledMediaSegmentProviders` (by `providerName`).

```json
{"jsonrpc": "2.0", "id": 8, "method": "segments.get", "params": {
  "kind": "Episode",
  "lookup": {
    "name": "Example Show - S01E03",
    "path": "Example Show - S01E03.mkv",
    "indexNumber": 3,
    "parentIndexNumber": 1,
    "providerIds": {"Tvdb": "654322"},
    "series": {"name": "Example Show", "year": 2001, "providerIds": {"Tvdb": "123456"}}
  },
  "runtimeTicks": 26400000000,
  "chapters": [{"startTicks": 0, "name": "Chapter 01"}, {"startTicks": 1200000000, "name": "Chapter 02"}]
}}
```

```json
{"jsonrpc": "2.0", "id": 8, "result": {"segments": [
  {"type": "Intro", "startTicks": 200000000, "endTicks": 500000000},
  {"type": "Outro", "startTicks": 25200000000, "endTicks": 26400000000}
]}}
```

- `type` is one of the [segment types](#segment-types); times are in ticks (100 ns; one second
  is 10000000). Answer `{"segments": []}` when the plugin knows nothing about the item: the
  server remembers the answer, and later scans do not ask about the item again (a refresh or
  the task does). When the plugin cannot look the item up right now (its service is down, an
  API key is missing), answer an error instead: the next scan asks again.
- Segments must start at 0 or later and end after they start; others are dropped, as is
  everything after the first 100.
- The answer replaces what the plugin answered for the item before. Segments from other
  providers (chapter names, other plugins, imports) are kept; clients get them all.
- A failed request keeps the plugin's earlier segments and is asked again at the next scan. After
  three failures in a row the server does not ask the plugin for segments for 5 minutes (scans,
  refreshes and the task skip it meanwhile), then tries again.

### `$/cancelRequest`

Server → plugin, notification. The server no longer waits for the request with this `id`. Stop
working on it and answer it with error `-32800` (any answer is accepted and ignored).

```json
{"jsonrpc": "2.0", "method": "$/cancelRequest", "params": {"id": 3}}
```

### `$/log`

Plugin → server, notification. An alternative to stderr with a level: `error`, `warn`, `info` or
`debug`.

```json
{"jsonrpc": "2.0", "method": "$/log", "params": {"level": "warn", "message": "rate limited, waiting 10 s"}}
```

## Shared types

### Lookup

| Field | Type | Meaning |
| --- | --- | --- |
| `name` | string | The item's name (for files, as parsed from the file name). |
| `originalTitle` | string | When known. |
| `year` | integer | Production year, when known. |
| `providerIds` | object | Provider ids the item already has, such as `{"Tvdb": "123456"}`. |
| `path` | string | The file or folder **name** only, never a directory. |
| `indexNumber` | integer | Episode or season number. |
| `parentIndexNumber` | integer | The season number of an episode. |
| `premiereDate` | string | When known. |
| `series` | object | For seasons and episodes: `name`, `year`, `providerIds` and `displayOrder` of the series. |

For episodes the numbers are those of the file name; a plugin that supports display orders
interprets them in `series.displayOrder` (for example, in absolute order every episode except
specials is in season 1).

### ItemMetadata

Every field is optional; send only what you know.

| Field | Type |
| --- | --- |
| `name`, `originalTitle`, `sortName`, `overview`, `tagline` | string |
| `productionYear` | integer |
| `premiereDate`, `endDate` | string, ISO 8601 date (`2001-09-14`) or date-time |
| `status` | `"Continuing"` or `"Ended"` (series) |
| `airDays` | array of day names (`"Monday"` …) |
| `airTime` | string, such as `"21:00"` |
| `runtimeTicks` | integer, in 100-nanosecond ticks (one minute is 600000000) |
| `officialRating` | string, such as `"TV-14"` |
| `communityRating` | number, 0 to 10 |
| `genres`, `studios`, `tags`, `productionLocations` | arrays of strings |
| `providerIds` | object |
| `indexNumber`, `parentIndexNumber` | integer |
| `airsBeforeSeasonNumber`, `airsBeforeEpisodeNumber`, `airsAfterSeasonNumber` | integer (specials) |
| `people` | array of [PersonInfo](#personinfo) |

### PersonInfo

| Field | Type |
| --- | --- |
| `name` | string, required |
| `role` | string: the character, or the job for crew |
| `type` | `"Actor"`, `"GuestStar"`, `"Director"`, `"Writer"` or `"Producer"` |
| `imageUrl` | string |
| `providerIds` | object |
| `sortOrder` | integer: billing order |

### Item kinds

`Series`, `Season`, `Episode`, `Movie`, `Person`, `BoxSet`.

### Image types

`Primary`, `Backdrop`, `Banner`, `Logo`, `Art`, `Thumb`.

### Segment types

`Intro`, `Outro` (credits), `Recap`, `Preview`, `Commercial`, `Unknown`: upstream Jellyfin's
`MediaSegmentType` names. Clients offer to skip them; what they do with each type is the user's
choice.

## Errors

| Code | Meaning | When |
| --- | --- | --- |
| `-32700` | Parse error | The plugin received a line that is not JSON (answered with `id: null`). |
| `-32600` | Invalid request | Not a JSON-RPC request. |
| `-32601` | Method not found | A method the plugin does not implement. |
| `-32602` | Invalid params | Bad parameters; for `configure`, rejected settings with `data.fields`. |
| `-32603` | Internal error | Anything else that went wrong in the plugin. |
| `-32001` | Not configured | The plugin cannot answer until it is configured (for example the API key stopped working). The server shows the message. |
| `-32002` | Rate limited | The web service the plugin uses refused because of too many requests. |
| `-32800` | Request cancelled | The answer to a cancelled request. |

A failed `metadata.get`, `images.list` or `segments.get` does not stop a refresh: the server goes
on with the next provider.

## Versions

The server rejects a manifest whose `manifestVersion` or `protocol` it does not support, and stops
a plugin whose `initialize` answer has another `protocolVersion`. New optional fields may be added
to version 1 at any time, which is why unknown fields must be ignored.

New capabilities and their methods are added to version 1 too; a plugin without them keeps
working unchanged, and the server never sends a method of a capability the plugin does not
declare. `segments` (`segments.get`) is newer than the first servers with plugins: a server
older than it rejects a manifest that lists it (the plugin shows as *Malfunctioned*), so a plugin
that must also run on such servers should ship a manifest without it.
