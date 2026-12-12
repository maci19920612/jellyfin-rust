# Plugins

A jellyfin-rust plugin is a **separate program** that the server starts and talks to. It can be
written in any language that can read lines from stdin and write lines to stdout: the server sends
JSON-RPC 2.0 requests, one per line, and the plugin answers the same way. A `plugin.json` file next
to the program tells the server what the plugin is, what it can do and which settings it has; the
dashboard builds the plugin's settings form from it.

- [Writing a plugin](writing-a-plugin.md): a tutorial that builds the same small metadata plugin in
  Python (no SDK) and in Rust (with `jf-plugin-sdk`), installs it and tests it.
- [Protocol and manifest reference](protocol.md): every message, every manifest field, the error
  codes and the time limits.
- Examples: [`plugins/example-python`](../../plugins/example-python),
  [`plugins/example-rust`](../../plugins/example-rust), a segment provider in
  [`plugins/example-segments`](../../plugins/example-segments), and the TheTVDB plugin in
  [`plugins/tvdb`](../../plugins/tvdb) for a complete one.

## What plugins can do

With protocol version 1 a plugin can:

- provide **metadata** for series, seasons, episodes, movies, people and collections, and answer
  searches (used by the Identify dialog);
- provide **remote images** (posters, backdrops, banners, logos…), which the server downloads;
- provide **episode lists**, so the server can offer other episode orders (for example DVD or
  absolute order) and show missing episodes;
- declare **provider ids** (such as `Tvdb`) and **external links** shown on item pages;
- run **scheduled tasks** that ask the server to refresh items;
- provide **media segments** (intros, credits, recaps, previews, commercials) for episodes and
  movies from what the server knows about them (names, numbers, provider ids, runtime, chapter
  names), for example from an online database or a list of their own. The web player and other
  clients show *Skip Intro* for them;
- declare **settings**, which an admin edits in Dashboard → Plugins.

A plugin cannot change the web client, add API endpoints, react to playback, or read your media
files or the server's database.

## Jellyfin's .NET plugins do not work

Jellyfin plugins are .NET assemblies (`.dll` files) loaded into the Jellyfin server process.
jellyfin-rust is not a .NET program and cannot load them. Copying a Jellyfin plugin folder into
`appData/plugins` does nothing: a folder without a `plugin.json` is ignored.

| Jellyfin plugin | In jellyfin-rust |
| --- | --- |
| TheTVDB | Rewritten as a jellyfin-rust plugin ([`plugins/tvdb`](../../plugins/tvdb)); not installed by default. It needs your own TheTVDB API key. |
| TMDb | Built into the server (`--tmdb-api-key`); not a plugin. |
| Jellyfin Enhanced | Not available. It changes the web client and adds server endpoints, which plugins cannot do. |
| Intro Skipper | Not available. It analyses the audio and video of media files, which plugins cannot read. A plugin with the `segments` capability can provide intros and credits from other sources (see [`plugins/example-segments`](../../plugins/example-segments)), the server finds them in chapter names, and `import-jellyfin` copies the segments Intro Skipper found. |
| Trakt | Not available. It needs playback events and per-user accounts, which protocol 1 does not provide. |
| Any other | Not available unless someone writes it as a jellyfin-rust plugin. |

## Installing a plugin

1. Get the plugin's folder. It holds a `plugin.json` and the program it names as `entry`, plus
   whatever files the plugin needs.
2. Copy the folder into the server's plugins directory under any name:
   `/path/to/appData/plugins/<name>/` (`/config/plugins/<name>/` in the Docker image).
3. Make sure the entry is executable: `chmod +x /path/to/appData/plugins/<name>/<entry>`.
4. Restart the server. Plugins are found when the server starts.
5. Open **Dashboard → Plugins** and press **Enable** on the plugin's card. A new plugin is listed
   as *Disabled*: it does not run or reach the network until an admin turns it on. Once enabled it
   starts right away; no restart is needed.
6. If the card then shows *Not configured* (for example an API key is missing), open **Settings**,
   fill them in and save. Enable the plugin before you enter an API key: only a running plugin can
   check the key before it is saved.

The server remembers the choice: an enabled plugin stays enabled across restarts and updates, and
**Disable** turns it off again. Without the web UI, an admin's access token or an API key
(**Dashboard → API Keys**) can do the same; `GET /Plugins` lists each plugin's `Id` and `Version`:

```sh
curl -X POST -H "X-Emby-Token: <API key>" http://<server>:8096/Plugins/<Id>/<Version>/Enable
```

**Bundled plugins** live in a read-only directory that comes with the server: `<server exe
dir>/plugins` when it exists, or wherever `--bundled-plugins-dir` / `JF_BUNDLED_PLUGINS_DIR`
points. The Docker image and `start.sh` ship none; the option is for packaging a server together
with plugins. Bundled plugins start *Disabled* like any other, and cannot be uninstalled, only
disabled. To update one, install the newer version into `appData/plugins`: when both directories
hold a plugin with the same `id`, the copy in `appData/plugins` is used.

## Managing plugins

Dashboard → Plugins lists every plugin with its status:

| Status | Meaning |
| --- | --- |
| Active | Running and ready. |
| Not configured | Running, but the plugin says it cannot work yet; its message says why (for example "API key missing"). Open Settings. |
| Disabled | Turned off by an admin, or a new plugin nobody has enabled yet. Its settings are kept. Press Enable to start it. |
| Malfunctioned | Its manifest is invalid, it could not be started, or it crashed three times within ten minutes. The card shows the reason and the plugin's last output. Fix the cause and press Enable. |
| Missing | It was installed before, but its folder is gone. Its settings are kept in case it comes back; it then starts *Disabled* again. |

- **Settings** opens a form built from the plugin's manifest. Secret settings (API keys, PINs) are
  never sent back to the browser: the form only shows whether one is set. Leave the field empty to
  keep the stored value, type a new one to replace it, or press Clear. When you save, the running
  plugin checks the new settings first; if it rejects them, the errors appear under the fields and
  the old settings stay. Accepted settings are stored and the plugin is restarted with them.
- **Disable** stops the plugin; **Enable** starts it again. The media segments a disabled
  plugin found are hidden until it is enabled again.
- **Uninstall** (only for plugins in `appData/plugins`) stops the plugin and deletes its folder, its
  data directory and its settings. Its media segments are hidden (installing it again shows them).
- **Updating** a plugin: replace its folder with the new version and restart the server.

Each plugin gets a private data directory for caches and state:
`/path/to/appData/plugin-data/<id>/`, where `<id>` is the plugin id in lowercase without dashes.

## What a plugin may access (sandbox)

The server starts each plugin through itself (`jf-server __plugin-launch …`), which restricts the
process before the plugin's program runs. The restrictions stay for the plugin's lifetime and
apply to everything it starts.

On **Linux**:

- **Files** (Landlock, where the kernel supports it): it can read its own folder and the system
  paths programs need (shared libraries, certificates, `/etc/resolv.conf`, `/etc/hosts`,
  `/etc/nsswitch.conf`), and read and write its data directory. It cannot see your media, the
  database or the rest of `appData`. It may run programs from its folder and the system paths, so
  script plugins can use their interpreter.
- **Network**: outgoing connections are allowed (metadata plugins call web services). On kernels
  with Landlock network rules (Linux 6.7 and later) it cannot listen on TCP ports.
- **Limits**: no core dumps, at most 256 open files, at most 4 GiB of address space, and
  `no_new_privs` (it cannot gain privileges through setuid programs).

On **macOS** only the limits apply: a plugin can read what the server's user can read.

On every platform the environment is cleared except `PATH`, `LANG`, `TZ`, `HOME` and `TMPDIR` (both
set to the data directory) and `JF_PLUGIN_DATA_DIR`, and the plugin starts with its own folder as
the working directory. **Install only plugins you trust**, and on macOS keep in mind that the
sandbox does not limit file access.

## Troubleshooting

- **The plugin is not listed.** The server could not read its `plugin.json`, or the manifest's `id`
  is not a GUID. The server log says which: look for `skipping plugin` at startup.
- **Malfunctioned right after a restart.** The manifest has a problem the card names: the entry is
  missing, not executable or outside the plugin's folder, `manifestVersion` or `protocol` is not
  supported, or a setting is declared twice.
- **Malfunctioned after running for a while.** The plugin crashed or wrote something that is not a
  protocol message to stdout three times within ten minutes. The card shows its last lines of
  stderr; the server log has all of them.
- **Not configured.** The plugin's own message says what is missing. Open Settings.
- **Plugin output in the server log.** Everything a plugin writes to stderr, and every `$/log`
  message, is logged with the target `plugin` and a `plugin=<name>` field, at most 100 lines a
  second, each cut at 4 KiB. To see a plugin's debug messages, start the server with
  `RUST_LOG=info,plugin=debug`.
- **Slow answers.** A metadata, image or episode request that takes longer than 30 seconds fails and
  is cancelled; the plugin keeps running.
