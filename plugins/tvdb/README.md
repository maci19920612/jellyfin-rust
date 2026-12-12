# TheTVDB plugin for jellyfin-rust

Metadata, images, episode orders and missing episodes from [TheTVDB](https://thetvdb.com) for
series, seasons, episodes, movies and people. It is a rewrite, as a jellyfin-rust plugin, of
Jellyfin's [TheTVDB plugin](https://github.com/jellyfin/jellyfin-plugin-tvdb) (version 24), whose
.NET code cannot run in jellyfin-rust.

The plugin is not installed by default: the Docker image and `start.sh` ship no plugins. Build it
and copy it into the server's plugins folder (below). It then starts **Disabled**: it does not run
or contact TheTVDB until you turn it on, and it stays **Not configured** until it has an API key.

## Installing

Build it for the machine the server runs on and put the folder in `appData/plugins/tvdb`
(`/config/plugins/tvdb` inside the container):

- **Release bundle for another Docker host**: `./build-release.sh --plugin tvdb` also writes
  `release-v<version>/plugins/tvdb`, built for the image's platform. On the host, copy that folder
  into the bundle's `app_data/plugins/` and restart the container (`docker compose restart`).
- **Docker Compose on this machine**: from the repository root,
  `docker build --target plugin-tvdb --output type=local,dest=./app_data/plugins .` writes
  `app_data/plugins/tvdb` (use your `JF_APP_DATA_DIR` if you set one); then
  `docker compose restart`.
- **`start.sh` or a native build**: from the repository root,

  ```sh
  cargo build --release -p jellyfin-rust-plugin-tvdb
  mkdir -p app_data/plugins/tvdb
  cp target/release/jellyfin-rust-plugin-tvdb plugins/tvdb/plugin.json plugins/tvdb/LICENSE \
    app_data/plugins/tvdb/
  ```

  then restart the server.

To update the plugin, install the new build the same way and restart; it stays enabled.

A server that ran a version with the plugin built in lists it as **Missing** after the upgrade. Its
settings are kept: install it as above, restart, and press **Enable** again.

## Turning it on

1. Get a TheTVDB API key (below).
2. In jellyfin-rust, open **Dashboard → Plugins** and press **Enable** on the **TheTVDB** card.
   The plugin starts right away (no restart needed) and the card shows **Not configured**.
3. On the same card, open **Settings**, paste the key (and the PIN, if you were given one) and
   save. The plugin checks the key with TheTVDB before saving; a key TheTVDB refuses is not saved.
4. Enable TheTVDB for a library: **Dashboard → Libraries → (library) → Metadata downloaders /
   Image fetchers**. For TV libraries an active TheTVDB comes first by default.

The server remembers that you enabled it, across restarts and updates. **Disable** on the card
turns it off again; its settings are kept.

## Getting a TheTVDB API key

TheTVDB's API needs a key of your own; the plugin has none built in.

1. Create an account at [thetvdb.com](https://thetvdb.com) and sign in.
2. Open your account's API access page and create a key. Read TheTVDB's terms there; some keys
   come with a **subscriber PIN**.

## What it does

- **Series**: name and overview in your metadata language (with fallback languages), original
  title, premiere and end date, status, air days and time, runtime, the content rating for your
  country, genres, networks as studios, cast in billing order, and TheTVDB, IMDb, TheMovieDb and
  Zap2It ids. A series is found by any of those ids, or by name and year.
- **Seasons and episodes** in the series' **episode order**: aired (the default), DVD, absolute,
  alternate, regional, alternate DVD and alternate 2. Choose the order per series in
  **Edit metadata → Episode order**. Specials get their "airs before/after" placement in aired
  order. Episodes without numbers are found by air date.
- **Missing episodes**: after a series refresh, episodes TheTVDB lists that you have no file for
  become placeholders, shown dimmed in seasons when **Display missing episodes within seasons** is
  on in your display settings.
- **Movies**: translated name and overview, release date, runtime, rating, genres, studios, cast
  and crew with photos, and ids including TheTVDB's official collection.
- **People**: biography (in your language or a fallback), birth and death dates, birthplace,
  photo and ids, shown on person pages.
- **Images**: posters, backdrops, banners, logos and clear art for series, seasons and movies,
  episode stills and person photos, for refreshes and for the image picker.
- **Identify**: TheTVDB matches appear in the Identify dialog.
- **Links**: TheTVDB links on series, season, episode, movie and person pages.
- **Scheduled tasks** (Dashboard → Scheduled Tasks): *Check for metadata updates* refreshes the
  items TheTVDB changed recently; *Purge TheTVDB plugin cache* empties the plugin's cache.

## Settings

| Setting | Default | What it does |
|---|---|---|
| API key | — | Your TheTVDB v4 API key. Required. |
| Subscriber PIN | — | Only for keys that need a subscriber PIN. |
| Cache time for searches, in hours | 1 | How long search answers are reused. |
| Cache time for records, in days | 7 | How long series, episode, movie and person records are reused. |
| Fallback languages | none | Languages to use, in order, when a text is missing in the metadata language (two- or three-letter codes, one per line). |
| Fall back to the original language | off | Use the show's original language when no other language has the text. |
| Import original title | on | Store the original-language title as the original title. |
| Import season name | off | Use TheTVDB's season names instead of "Season 1", "Season 2", … |
| Include the original country in tags | off | Add the country of origin as a tag. |
| Include missing specials | on | Also make placeholders for missing specials (season 0). |
| Remove all missing episodes on refresh | off | Remove every missing-episode placeholder on the next series refresh and add none. |
| Look back this many hours for updates | 2 | How far back *Check for metadata updates* looks. |
| Update series / seasons / episodes / movies / people | off | Which kinds *Check for metadata updates* refreshes. With all off it does nothing. |

The server does not run scheduled tasks on their interval yet: start *Check for metadata updates*
from **Dashboard → Scheduled Tasks**.

## Privacy

The plugin talks to `api4.thetvdb.com` only, with your key, sending what is needed to look items
up: names, years and provider ids, never file paths or anything about your users. It caches
TheTVDB's answers in its data directory (`appData/plugin-data/<plugin id>/cache`).

## Credits and license

Based on [jellyfin-plugin-tvdb](https://github.com/jellyfin/jellyfin-plugin-tvdb) by the Jellyfin
contributors. Like the original, this plugin is licensed under the
[GNU General Public License v3.0](LICENSE) (GPL-3.0-only). Metadata and images come from
[TheTVDB](https://thetvdb.com); see TheTVDB's terms for how you may use them.
