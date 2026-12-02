<p align="center">
  <a href="https://github.com/jutsustudio/mangaki">Mangaki</a> ·
  <b>tanaki</b> ·
  <a href="https://github.com/jutsustudio/manga-translate">manga-translate</a> ·
  <a href="https://github.com/jutsustudio/novel-translate">novel-translate</a> ·
  <a href="https://github.com/jutsustudio/chapter-tracker">chapter-tracker</a> ·
  <a href="https://mangaki.app/blog/">Blog</a>
</p>

<p align="center">
  <img src="docs/hero.png" alt="tanaki: a folder of CBZ in, Komga API out" width="100%">
</p>

<p align="center">
  <a href="https://github.com/jutsustudio/tanaki/actions/workflows/ci.yml"><img src="https://github.com/jutsustudio/tanaki/actions/workflows/ci.yml/badge.svg" alt="CI"></a>
  <img src="https://img.shields.io/badge/Rust-2024-000000?logo=rust" alt="Rust 2024">
  <img src="https://img.shields.io/badge/binary-4%20MB%20static-fd4333" alt="4 MB static binary">
  <img src="https://img.shields.io/badge/API-Komga%20compatible-1c1c1e" alt="Komga compatible">
  <a href="LICENSE"><img src="https://img.shields.io/badge/License-MIT-fd4333" alt="MIT"></a>
</p>

<h1 align="center">
  <img src="docs/logo.png" alt="" width="72"><br>
  tanaki
</h1>

<p align="center">A tiny, fast server for a folder of CBZ files that speaks Komga's API.</p>

<p align="center">
  <a href="https://mangaki.app/tanaki/">Website</a> ·
  <a href="#quickstart">Quickstart</a> ·
  <a href="#library-layout">Library layout</a> ·
  <a href="#api">API</a> ·
  <a href="PERF.md">Performance</a>
</p>

---

[Komga](https://komga.org) is a full comics server: a web UI, users, OPDS, a JVM and a few
hundred megabytes of RAM. A reading app often needs only a dozen of its endpoints.

tanaki serves exactly those, field for field, from a folder of CBZ files. The
[Mangaki](https://github.com/jutsustudio/mangaki) iOS app and other Komga clients work
against it unchanged. It is a 4 MB static binary that idles at 12 MB of RAM, indexes
25,000 books in under 5 seconds and serves pages straight from the archive with one
positioned read.

It has no web UI, no OPDS, no users beyond one Basic-auth account, and no TLS (put it
behind a reverse proxy or a VPN such as Tailscale). It reads CBZ only.

## Highlights

- **Komga's JSON, exactly.** `SeriesDto`, `BookDto`, `PageDto` and Spring's page envelope,
  checked against Komga's source and pinned by golden tests.
- **Pages without copying.** Stored (uncompressed) CBZ entries are served with a single
  `pread` at a precomputed offset; `ETag` and `304` on every image.
- **Incremental scans.** A series is rebuilt only when its files change; a rescan of an
  unchanged 25k-book library takes 60–100 ms. File watching picks up new chapters.
- **Stable IDs.** Renaming a folder or a chapter file keeps its ID, so reading progress in
  the app survives.
- **Safe by default.** Wrong-password lockout, slow-client timeouts, a connection cap, and
  an index that survives an unmounted disk.

See [PERF.md](PERF.md) for the measurements.

## Quickstart

You need Docker with Compose, or a Rust toolchain ([Build](#build)).

**1. Lay out the library.** One folder per series, one CBZ per chapter
([details](#library-layout)):

```
/srv/manga/Neon Koi/0001.cbz
/srv/manga/Neon Koi/0002.cbz
```

**2. Start it.**

```bash
git clone https://github.com/jutsustudio/tanaki.git && cd tanaki
cp .env.example secrets.env && chmod 600 secrets.env   # set TANAKI_USER and TANAKI_PASSWORD
mkdir -p data && sudo chown 65534 data
LIBRARY_DIR=/srv/manga docker compose up -d --build
```

**3. Connect a client.** For Mangaki, print a QR code and scan it with the iPhone camera:

```bash
docker compose exec -e TANAKI_PUBLIC_URL=http://<host>:25600 tanaki /tanaki connect
```

Mangaki opens with the server filled in and tests the connection; tap Save. The
`mangaki://add-server?...` link printed under the code does the same when opened on the
phone. Any Komga client can also connect by hand with `http://<host>:25600` and the same
user and password; Mangaki also accepts `http://user:password@<host>:25600` pasted into
the URL field.

## Configuration

All settings are environment variables; [.env.example](.env.example) lists them.

| Variable | Default | Meaning |
|---|---|---|
| `TANAKI_LIBRARY` | required | Library root folder |
| `TANAKI_USER` | required | Basic-auth user name |
| `TANAKI_PASSWORD` | required | Basic-auth password |
| `TANAKI_DATA` | `./data` | Folder for `tanaki.db` (index and thumbnails) |
| `TANAKI_BIND` | `0.0.0.0:25600` | Listen address |
| `TANAKI_LIBRARY_NAME` | library folder name | Name shown in `/api/v1/libraries` |
| `TANAKI_PUBLIC_URL` | none | Address phones reach tanaki at, for `tanaki connect` |

`tanaki.db` is derived data. Deleting it only forces a full rescan.

Subcommands: `tanaki` runs the server, `tanaki connect` prints the Mangaki QR code and
link, `tanaki healthcheck` exits 0 when the server answers HTTP.

## Library layout

tanaki only reads the library. Whatever you use to fill it (an export script, a download
manager, your own scanner) must write this layout:

```
library/
  <Series folder>/
    series.json        # optional series metadata
    cover.jpg|png|webp # optional series cover; else the first page of the first book
    0001.cbz           # one book = one chapter; may contain ComicInfo.xml
    0010.5.cbz
    .0011.cbz.part     # dot-files and *.part are ignored: write, then rename
```

`series.json`, all fields optional, unknown fields ignored:

```json
{
  "title": "Neon Koi",
  "altTitles": ["ネオン鯉"],
  "summary": "...",
  "status": "ongoing|completed|hiatus|cancelled",
  "type": "manga|manhwa|manhua|comic",
  "readingMode": "paged|webtoon",
  "readingDirection": "LEFT_TO_RIGHT|RIGHT_TO_LEFT|VERTICAL|WEBTOON",
  "ageRating": 12,
  "year": 2026,
  "publisher": "...",
  "language": "en",
  "authors": [{ "name": "Mira Okafor", "role": "writer" }],
  "genres": ["Fantasy"],
  "tags": ["Rain"],
  "source": { "id": "my-shelf", "url": "https://example.org/neon-koi" }
}
```

`ComicInfo.xml` inside a book: `Series`, `Number`, `Volume`, `Title`, `Summary`,
`Writer`/`Penciller`/`Inker`/`Colorist`/`Letterer`/`CoverArtist`/`Editor`/`Translator`
(comma-separated), `Year`/`Month`/`Day`, `LanguageISO`, `Web`, `PageCount`, `Manga`, and
`<Pages><Page Image="0" ImageWidth="800" ImageHeight="1200"/></Pages>`. Page sizes from
`<Pages>` are used as is; missing ones are read from image headers.

How fields map to the API:

- Series title: `series.json` `title`, else `ComicInfo` `Series` of the first book, else the folder name.
- Status: `ongoing` → `ONGOING`, `completed` → `ENDED`, `hiatus` → `HIATUS`, `cancelled` → `ABANDONED`.
- Reading direction: `readingDirection`, else `WEBTOON` when `readingMode` is `webtoon`, else
  `RIGHT_TO_LEFT` when the first book's `Manga` is `YesAndRightToLeft`, else empty.
- `metadata.type` (a Mangaki addition, absent in real Komga): `type` from `series.json`.
- Book order and `metadata.numberSort`: `ComicInfo` `Number`, else the first number in the file
  name (`0010.5.cbz` → 10.5). Books with neither come after the highest number, in file-name
  order (`Extra.cbz` after chapter 10.5 gets 11), so they never take a real chapter's number.
- Pages: image entries (`jpg jpeg png webp gif avif jxl`) in natural order; dot-files and
  `__MACOSX` are skipped.

Pages should be stored uncompressed (`zip -0`, the usual for CBZ): stored pages are served
with one positioned read. Deflated pages work but are inflated per request.

IDs are hashes, so they survive rescans and database rebuilds:

- Series: of `series.json` `source.url` (or `source.id`) when present, so renaming the folder
  keeps the ID; otherwise of the folder name. If two folders share a source, the one indexed
  first keeps it and the other falls back to its folder name.
- Book: of the series ID and the chapter number when that number is unique in the series, so
  renaming `0002.cbz` to `Chapter 2.cbz` keeps the ID and `created`; otherwise of the file name.

## API

All endpoints need `Authorization: Basic ...`; anything else gets `401`. Ten different wrong
passwords from one address (one IPv6 /64) within a minute lock it out for a minute: `429`
with `Retry-After`, even for the right password. Repeating the same wrong password counts
once, so a device with an old saved password gets `401` but does not lock out the others.
Requests without credentials do not count. Behind a reverse proxy every client shares the
proxy's address, so ten different wrong passwords across all devices lock out every device
for that minute.

Connections that do not send complete request headers within 10 s, or stay idle for 10 s
between requests, are closed; at most 1024 are open at once.

| Method | Path | Notes |
|---|---|---|
| GET | `/api/v1/libraries`, `/api/v1/libraries/{id}` | The single library |
| POST | `/api/v1/libraries/{id}/scan` | Starts a rescan, `202` |
| GET | `/api/v1/series` | `page`, `size` (default 20, max 2000), `unpaged`, `search`, `sort=metadata.titleSort\|created\|lastModified,asc\|desc` |
| GET | `/api/v1/series/{id}` | |
| GET | `/api/v1/series/{id}/thumbnail` | JPEG, `ETag` and `304` |
| GET | `/api/v1/series/{id}/books` | `page`, `size`, `unpaged`, `sort=metadata.numberSort,asc\|desc` |
| GET | `/api/v1/books/{id}` | |
| GET | `/api/v1/books/{id}/pages` | `[{number, fileName, mediaType, width, height, sizeBytes, size}]` |
| GET | `/api/v1/books/{id}/pages/{n}` | Raw image, 1-based, `ETag` and `304` |

JSON shapes follow Komga's DTOs field for field (`SeriesDto`, `BookDto`, `PageDto`,
`LibraryDto`, Spring's page envelope). Read progress, collections and locks are not
implemented: their fields are present with neutral values.

Like Komga, every response carries `Cache-Control: private, max-age=0, must-revalidate`:
clients may keep images but check them on each use, which costs a `304` thanks to the
`ETag`. A changed cover or re-downloaded chapter therefore shows up at once.

As in Komga, `/api/v1/series/{unknown}/books` returns an empty page rather than `404`.

## Scanning

A full scan runs at start, on the scan endpoint and 2 s after the library stops changing
(file watching), or 30 s after the first change while it keeps changing. A series is
rebuilt only when the names, sizes or mtimes of its files changed, and within it only
changed books are reopened. Reads continue during a scan.

When every indexed series is missing at once (an unmounted or empty library disk), the scan
logs an error and keeps the index instead of deleting it. Delete `tanaki.db` to reset it on
purpose.

## Deploy

### Docker

The image is the static binary on `scratch` (about 4 MB), running as user 65534.

The library is mounted read-only at `/library`, the index lives in `./data`. The compose
health check runs `tanaki healthcheck`.

### Build

```bash
cargo build --release                      # native, target/release/tanaki
```

A static Linux binary (needs `zig` and `cargo-zigbuild`, because SQLite is compiled from C):

```bash
rustup target add x86_64-unknown-linux-musl
cargo zigbuild --release --target x86_64-unknown-linux-musl
```

### systemd

`/etc/tanaki.env`, mode `0600`:

```
TANAKI_LIBRARY=/srv/manga
TANAKI_DATA=/var/lib/tanaki
TANAKI_USER=reader
TANAKI_PASSWORD=change-me
```

`/etc/systemd/system/tanaki.service`:

```ini
[Unit]
Description=tanaki CBZ server
After=network-online.target
Wants=network-online.target

[Service]
EnvironmentFile=/etc/tanaki.env
ExecStart=/usr/local/bin/tanaki
DynamicUser=yes
StateDirectory=tanaki
ReadOnlyPaths=/srv/manga
ProtectSystem=strict
ProtectHome=yes
NoNewPrivileges=yes
Restart=on-failure

[Install]
WantedBy=multi-user.target
```

```bash
systemctl daemon-reload && systemctl enable --now tanaki
```

`DynamicUser` needs the library to be world-readable; otherwise set `User=` to an account
that can read it.

## Contributing

Bug reports and pull requests are welcome. tanaki stays small on purpose: a feature that
Komga clients do not call, or that needs a web UI, is out of scope. For anything larger
than a fix, open an issue first.

Before you send a pull request, run what CI runs on Linux and macOS:

```bash
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
```

The contract tests in `tests/api.rs` write a fixture library to disk, scan it and drive
every endpoint in-process; `tests/golden/` holds the expected JSON
(`UPDATE_GOLDEN=1 cargo test` rewrites it). A change to a response shape should come with
a golden diff that matches Komga. `cargo run --release --example genlib` makes a synthetic
library for benchmarks.

## Related

- [Mangaki](https://mangaki.app/): the iOS reader tanaki was built for
  ([source](https://github.com/jutsustudio/mangaki)).
- [manga-translate](https://github.com/jutsustudio/manga-translate): translates manga and manhwa
  pages and writes CBZ files you can add to a tanaki library.
- [novel-translate](https://github.com/jutsustudio/novel-translate): translates web novels
  chapter by chapter with any OpenAI-compatible chat model.
- [chapter-tracker](https://github.com/jutsustudio/chapter-tracker): your own reading list for
  manga, manhwa, manhua and novels on Cloudflare's free plan.
- [Komga](https://komga.org): the full comics server whose API tanaki implements. tanaki is
  not affiliated with the Komga project.

## License

MIT. See [LICENSE](LICENSE).

The logo was generated with Codex. The banner is rendered from `docs/hero.html`:

```bash
cd docs && "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome" --headless=new \
  --hide-scrollbars --force-device-scale-factor=2 --window-size=1200,880 \
  --screenshot="$PWD/hero.png" "file://$PWD/hero.html"
```
