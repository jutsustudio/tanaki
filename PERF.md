# Performance

Measured 2026-11-12 on an Apple M4 (10 cores, 16 GB), macOS, release build. The machine
was shared with other build jobs (load average 17–31), so treat the numbers as conservative
and comparable only with each other. There was no Komga to compare against: Docker was not
running on the test machine, so all numbers are absolute.

## Library

`cargo run --release --example genlib -- bench 50 50 40` generated 50 series × 50 books × 40
pages (800×1200 grayscale JPEG, 14 KB, stored), with `ComicInfo.xml` and `series.json`.
Series 51–500 are hard links to the same CBZ files with their own `series.json`: **500 series,
25,001 books, 1,000,040 pages**, 1.4 GB on disk. Each path is still indexed separately, but
file reads hit a warm page cache, so the cold-scan numbers measure CPU and SQLite rather than
disk.

## Binary size

| Build | Size |
|---|---|
| `aarch64-apple-darwin`, `opt-level = 3` (shipped) | 3.6 MB |
| `aarch64-apple-darwin`, `opt-level = "z"` | 2.3 MB |
| `x86_64-unknown-linux-musl`, `opt-level = 3`, static | 4.1 MB |

Both use `lto = "fat"`, `codegen-units = 1`, `panic = "abort"`, `strip = true`. The musl build
was produced with `cargo zigbuild`; it is a static ELF and was run (scan, serve, health check)
in a `linux/amd64` Alpine container. The Docker image (`scratch` + the aarch64 musl binary) is
4.2 MB.

`opt-level = 3` stays the default: `z` saves 1.3 MB but makes the cold scan 20–50 % slower
(4.7–4.9 s vs 5.9–7.3 s) and HTTP throughput 2–8 % lower.

## Scan

| | Time |
|---|---|
| Cold scan, empty index (25,001 books, 500 thumbnails) | 4.7–4.9 s |
| Rescan, nothing changed | 54–98 ms |
| Rescan after adding one book to one series | 245 ms |
| File-watch trigger to rescanned | 2 s quiet (at most 30 s) + the rescan |

Index size: **71 MB** (`tanaki.db`, 16 KiB pages), of which 5.5 MB is the 500 JPEG thumbnails.
That is about 2.8 KB per book: the precomputed book JSON (1 KB), the parsed metadata (0.2 KB)
and the page index (0.8 KB for 40 pages).

An earlier design with a row per page and cached pages JSON needed 266 MB and 30 s; see the
commit that replaced it.

## HTTP

`oha -z 8s -c 64`, HTTP/1.1 keep-alive on localhost, Basic auth on every request. Two rounds;
the range is shown.

| Endpoint | req/s | p50 | p99 |
|---|---|---|---|
| `GET /api/v1/series?size=24&sort=metadata.titleSort,asc` | 29.5k–32.0k | 2.0 ms | 4.1–5.8 ms |
| `GET /api/v1/series/{id}/books?size=100&sort=metadata.numberSort,desc` | 18.8k–19.5k | 3.2 ms | 6.7–7.8 ms |
| `GET /api/v1/books/{id}/pages/{n}` (14 KB stored page) | 39.3k–48.8k | 1.1–1.3 ms | 3.5–5.7 ms |

A single 10 s run of the other endpoints, under heavier load from other jobs:

| Endpoint | req/s | p50 | p99 |
|---|---|---|---|
| `GET /api/v1/series/{id}` | 52.5k | 0.5 ms | 14.0 ms |
| `GET /api/v1/series/{id}/thumbnail` | 53.1k | 0.7 ms | 9.4 ms |
| `GET /api/v1/books/{id}/pages` | 36.9k | 1.2 ms | 9.3 ms |
| `GET /api/v1/series?search=series%2004` | 6.3k → 21.4k | 6.8 → 2.8 ms | 76 → 6.2 ms |

These runs predate the switch to Komga's `Cache-Control: private, max-age=0, must-revalidate`;
the header is a constant, so the numbers hold.

Search still tests every series (`instr` on a lower-cased title column), but since the
`search` column was added to the `series_sort` index it reads the index instead of every row
with its JSON, which made it 3.4× faster. An FTS index is the next step if libraries grow 100×.

### Blocking pool and connection handling

SQLite reads moved from the async workers to the blocking pool (at most 8 at a time), and
the server now runs its own accept loop with a 10 s header timeout. An A/B run against the
previous build, both serving the same library side by side with `oha -z 4s -c 64`,
alternated twice under load average 22–29:

| Endpoint | Before | After |
|---|---|---|
| `GET /api/v1/series?size=24` | 19.9k–35.9k | 21.6k–33.7k |
| `GET /api/v1/books/{id}/pages/3` | 14.1k–25.4k | 14.5k–33.4k |
| `GET /api/v1/series/{id}/thumbnail` | 14.9k–31.9k | 17.4k–22.2k |

The ranges overlap: no difference shows above the noise of the shared machine. Cold scans
in the same session were 9–16 s for the old build and 12 s for the new one, also noise
compared with the 4.7–4.9 s measured on a quieter machine.

## Memory

| State | RSS |
|---|---|
| Idle, index already built | 12–13 MB |
| Right after a cold scan | 27 MB |
| During or right after a load run | 13–37 MB (search peaked at 33 MB) |

## Reproduce

```bash
cargo build --release
cargo run --release --example genlib -- /tmp/bench 500 50 40   # 14 GB; or 50 series + hard links as above
TANAKI_LIBRARY=/tmp/bench TANAKI_DATA=/tmp/bench-data TANAKI_USER=u TANAKI_PASSWORD=p ./target/release/tanaki
oha -z 8s -c 64 -H 'Authorization: Basic dTpw' 'http://127.0.0.1:25600/api/v1/series?size=24'
```
