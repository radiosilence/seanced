# Benchmarks

What séanced costs to run with a large share, and how fast it answers, as
measured on one machine. No other client was measured the same way, so there
are no comparative figures here.

## Setup

- **Machine:** Apple M1 Pro (8 cores), 16 GB, macOS 27.0.1, internal SSD.
- **Build:** séanced 0.30.8, `cargo build --release`.
- **Library:** 210,000 files in 15,000 album folders under 3,000 artists
  (195,000 FLAC tracks and 15,000 covers), written by
  `scripts/bench-library.py ROOT 3000 5 13`. The files are sparse and hold no
  audio: their sizes are realistic, but nothing can read their headers or
  tags. The share scan's walk and index are therefore measured, while reading
  audio headers and tags is not, since it fails at once on these files.
- **Network:** séanced logged in to `slsk-testserver` on loopback (the
  `dev_network` example), sharing the library. The test server carries no
  distributed search traffic, so idle means idle.
- **Client:** the `bench_peer` example, a second engine on the same server. It
  times each search from sending it to séanced's answer arriving, and each
  browse from asking to the whole share list having arrived and been parsed:
  20 rounds of three queries that each name one album, and 20 browses.

## séanced

| | Measured |
|---|---|
| Share scan, first start: walk and index 210,000 files | 2.3 s |
| Share scan, restart, with the probe cache | 3.8 s |
| CPU for a whole restart, scans included | 4.9 s |
| CPU while idle | 0.06 s over 120 s |
| Memory while idle, after a restart | 281 MB (peak 511 MB) |
| Memory while idle, after the first start | 411 MB (peak 1.6 GB) |
| Search answer, loopback | median 0.2 ms, p95 0.3 ms over 60 searches |
| Browse of all 210,000 files, loopback | median 49 ms, p95 54 to 69 ms over 20 browses, in two runs |

Memory is macOS's physical footprint (`footprint -p`), which counts
compressed pages. `ps` reports a resident size of tens of megabytes once macOS
compresses idle pages, so it says little here. The first start's higher peak
is the start that builds the library index and the probe cache from nothing;
a restart reads both from the state directory.

The latencies are séanced's own work plus local TCP; a peer on the internet
adds its network round trips.

## The engine under load

The engine's load test (`crates/slsk-engine/tests/load.rs`) queues 40,000
transfers at once in each direction through real sockets on loopback: one
client downloading 1,000 files from each of 40 peers, and one library serving
1,000 files to each of 40 clients, every byte checked on arrival.

On the machine above, the download half passes: 40,000 files from 40 peers in
130.8 s, 306 files a second. The upload half moved all 40,000 files in
122.9 s, 325 files a second, but the serving engine counted 6 failed upload
attempts, which the clients retried. The test requires none, so it fails on
this machine, the same way on two runs
([#311](https://github.com/radiosilence/seanced/issues/311)).

## Reproducing

```sh
cargo build --release -p seanced --bin seanced --example dev_network --example bench_peer
mkdir -p /tmp/bench/empty
scripts/bench-library.py /tmp/bench/music 3000 5 13 > /tmp/bench/queries.txt
target/release/examples/dev_network 127.0.0.1:22431 /tmp/bench/empty /tmp/bench/network &
# séanced as in the README, with SLSK_SERVER=127.0.0.1:22431, SLSK_USERNAME=bench-sharer, SLSK_PASSWORD=bench,
# LIBRARY_DIR=/tmp/bench/music and STATE_DIR=/tmp/bench/state
tr '\n' '\0' < /tmp/bench/queries.txt | xargs -0 target/release/examples/bench_peer 127.0.0.1:22431 bench-sharer 20
footprint -p "$(pgrep -x seanced)"
cargo test --release -p slsk-engine --test load -- --ignored --nocapture
```
