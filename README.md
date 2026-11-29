# seanced

seanced is a Soulseek client and music library manager that runs as a service
on a home server. It shares the library with the Soulseek network, finds and
downloads albums, checks that lossless files were not made from lossy ones,
identifies them against MusicBrainz, Discogs and AcoustID, and tags and files
them into the library, where it can later re-tag, re-file, enrich and correct
them. It is driven from its web UI, from its GraphQL API, or by an assistant
over MCP, and all three reach the same operations.

It suits someone who keeps their music on a server they run and wants
Soulseek to feed it from a phone or an assistant as readily as from a desk.
Asked for "Boards of Canada Twoism", it searches the network, picks the best
lossless copy from a peer with a free upload slot, downloads it, matches it to
a release, tags it, fetches cover art, and files it where the library's naming
rules say it belongs. Anything it is unsure of waits for a person to decide.

## Quick start

It needs a Soulseek account, a Linux host with Docker, and one directory that
holds both the library and the downloads. One mount for both makes an import
a rename rather than a copy, and gives spare copies somewhere to go beside the
library.

```sh
MEDIA=/srv/media    # holds music/ (the library) and downloads/
STATE=/srv/seanced  # the database and caches; a local disk, not a network share
mkdir -p "$MEDIA/music" "$STATE"

cat > seanced.env <<EOF
SEAL_KEY=$(openssl rand -base64 32)
SLSK_USERNAME=your-soulseek-name
SLSK_PASSWORD=your-soulseek-password
LIBRARY_DIR=/media/music
STAGING_DIR=/media/downloads/incomplete
COMPLETE_DIR=/media/downloads/complete
EOF
chmod 600 seanced.env
```

The container runs as the user `--user` names, which below is whoever runs
`docker run`; that user must be able to write to both directories and to the
library's files, which tagging and re-filing rewrite. `SEAL_KEY` encrypts the
Soulseek credentials the service stores, so keep the file: a new key cannot
read what the old one sealed. The credentials can also be left out and entered
in the web UI's status line on the first visit.

To try it on the host itself, run it on the host's network with sign-in off.
With `UI_INSECURE_NO_AUTH=1` the service refuses to start unless the web UI is
bound to loopback, and the other two listeners are bound there too:

```sh
docker run -d --name seanced --restart unless-stopped \
  --network host --user "$(id -u):$(id -g)" \
  --env-file seanced.env \
  -e UI_INSECURE_NO_AUTH=1 \
  -e UI_ADDR=127.0.0.1:8080 -e INTERNAL_ADDR=127.0.0.1:8081 -e METRICS_ADDR=127.0.0.1:9464 \
  -v "$MEDIA:/media" -v "$STATE:/data" \
  ghcr.io/radiosilence/seanced:v0
```

Open <http://127.0.0.1:8080> on the host (or through `ssh -L 8080:127.0.0.1:8080`
from another machine). The status line shows the login; Downloads is the first
page, and Search and the Library are in the nav. Forward TCP 2234, the peer
port, on the router: peers behind NAT can reach the client only through it.

To use it from other devices, put the web UI behind HTTPS and an OpenID
Connect sign-in. The session cookie is `Secure`, so the UI must be served over
HTTPS, and the issuer must answer at `/oauth2/auth` and `/oauth2/token` as Ory
Hydra does, since the discovery document is not read. Register the client with
the redirect URI `<PUBLIC_URL>/auth/callback`. Anyone the issuer signs in is
admitted, so allow only the people who may use it. Add the client secret to
`seanced.env` as `OIDC_CLIENT_SECRET`, then:

```sh
docker run -d --name seanced --restart unless-stopped \
  --user "$(id -u):$(id -g)" \
  --env-file seanced.env \
  -e PUBLIC_URL=https://seanced.example.com \
  -e OIDC_ISSUER=https://auth.example.com -e OIDC_CLIENT_ID=seanced \
  -p 2234:2234 \
  -p 127.0.0.1:8080:8080 -p 127.0.0.1:8081:8081 -p 127.0.0.1:9464:9464 \
  -v "$MEDIA:/media" -v "$STATE:/data" \
  ghcr.io/radiosilence/seanced:v0
```

Then proxy `https://seanced.example.com` to `127.0.0.1:8080`.
[`deploy/compose/docker-compose.yml`](deploy/compose/docker-compose.yml) is the
same as a compose file. On Kubernetes, the Pulumi component in
[`deploy/pulumi`](deploy/pulumi/README.md) deploys it with its volumes,
NetworkPolicy and a UPnP mapper for the peer port.

The image is tagged `v<major>`, `v<major>.<minor>`, `v<version>` and `latest`
by each release, and `main` by each commit to main.

### Connecting an assistant

MCP is served over streamable HTTP at `/mcp` on the internal port, as two
tools: `slsk_schema`, which returns the GraphQL schema, and `slsk`, which runs
a query or mutation. With Claude Code on the same host:

```sh
claude mcp add --transport http seanced http://127.0.0.1:8081/mcp
```

The internal port has no authentication, and anyone who reaches it drives the
client. Keep it on loopback or behind a proxy that authenticates the MCP
client; never publish it.

### GraphQL

GraphQL is `POST /graphql` on the same port:

```sh
curl -s http://127.0.0.1:8081/graphql -H 'content-type: application/json' \
  -d '{"query":"{ status { state username sharedFiles } }"}'
```

`docker run --rm ghcr.io/radiosilence/seanced:v0 schema` prints the schema.

## The web UI

The web UI reaches everything GraphQL does, so a phone is a full client. Each
page has its own address, so a reload, a shared link, or back and forward
draw the same thing, and each is kept current by a stream from the server,
driven by what changed rather than by a timer.

- **Downloads** (`/`): every job, from searching through importing, with its
  stage and progress, and the actions a job in review, suspect or failed
  needs. A job's own page (`/jobs/<id>`) keeps its history, sources and the
  other copies found after the job is removed. A purchase link (a Bandcamp
  download, say) is imported from here too.
- **Search**: one tab per search, kept across restarts, with results grouped
  into folders per user and each peer's online status.
- **Library**: every album, filtered by query, import date, duplicates or
  misfiled albums, with re-tagging, editing, re-filing, crediting, enrichment,
  album art and binning, each previewed before it is applied.
- **Uploads** and **Activity**: what is being uploaded and to whom, and who
  browses the shares, which searches they answer, and the last week's trends.
- **Wishlist**: searches kept running for albums nobody shares yet, each
  optionally grabbed when found.
- **Browse** and **Profile**: another user's shares as a tree, or this
  client's own, and a user's profile, or this account's, with its description
  and picture.
- **Chat**: rooms and private messages.
- **Bans**, **Settings** and **Triage**: banned users; upload slots, speed
  limits, the share rescan, interests and which release databases the tagger
  consults; and why recent albums did not import cleanly, grouped by cause.

Anything that changes the library or reaches other people asks first, and
library changes show exactly what they will write before writing it. The
pages in detail are in [docs/web-ui.md](docs/web-ui.md), and how they are
built is in [ARCHITECTURE.md](ARCHITECTURE.md).

## The library

[sift](https://github.com/radiosilence/sift) keeps an index of the library,
derived from the files, so the service can say which albums are held twice and
which are not where the current naming rules would put them, which a library
filed over years by different beets configurations always has. From the
Library page or GraphQL, albums can be re-matched against MusicBrainz or
Discogs and re-tagged in place, corrected by hand album-wide or per track,
re-filed by the current rules, credited to each artist of a collaboration,
enriched with ReplayGain, genres and synced lyrics, and given new cover art.
Spare copies go to a bin beside the library rather than being deleted.
Nothing deletes a file. [docs/library.md](docs/library.md) has the details.

## How a request becomes an album

1. `grab` searches, groups the results into folders per user, keeps those that
   name what was asked for, and ranks lossless first, then a free upload slot,
   queue length and speed. Four other folders are kept as fallbacks.
2. The files are queued with the peer, at a pace its per-user limits accept.
   Failures are retried from the same peer, then from the fallbacks, then by
   searching again.
3. Lossless files are checked for a lossy or upsampled source. An album that
   fails is held as `suspect` with per-track spectrograms.
4. sift matches the folder against MusicBrainz (and Discogs and AcoustID, when
   configured). A close match is tagged, given cover art and filed. Anything
   less certain waits in `review` with its candidates, for a person or an
   assistant to choose one, name another, or import the files by their own
   tags.

Each step, the transcode check's measurements, Discogs and AcoustID, purchase
links, the wishlist, and what is recorded when something goes wrong are in
[docs/importing.md](docs/importing.md).

## Sharing back

Soulseek works because people share what they download. This client is built
to give back at least as much as it takes, and its defaults reflect that.

- **Everything is shared, all the time.** The library it files albums into is
  shared by default (`SHARE_DIRS` defaults to `LIBRARY_DIR`), so every album it
  fetches becomes available to others, and as a daemon holding one login it
  serves the shares at any hour, not only while someone is at a keyboard.
- **Upload limits are generous.** 500 upload slots and no upload speed limit
  (`UPLOAD_SLOTS=500`, `UPLOAD_LIMIT=0`). Uploads are served round-robin, one
  file per user at a time, so many people are served at once. Each user may
  queue up to 2,000 files or 50 GiB.
- **It carries other people's searches.** It accepts children on the
  distributed search network, relays searches to them, and answers searches
  from its own shares.
- **It searches sparingly.** An assistant left to itself searches far more
  than a person would, and every search is relayed to thousands of peers.
  After a quiet spell a burst of four goes out a second apart, then searches
  are spaced three seconds apart and capped per hour (`SEARCHES_PER_HOUR`,
  default 600). The same words searched again within ten minutes reuse the
  earlier answers.
- **It says what it is.** The default user info (`DESCRIPTION`) identifies it
  as an automated client that shares its library, so sharers can decide for
  themselves how to treat it. A description saved from the Profile page
  replaces it.

Lowering these defaults reduces what the client gives while leaving what it
takes unchanged. Change them only when the host cannot sustain them.

## Running it

Besides the container, each release attaches static Linux binaries for
amd64 and arm64, with [a systemd unit](deploy/systemd/seanced.service) to run
one, and a Windows build that is tested in CI but run only by its users.
Wherever it runs:

1. **The peer port** (`LISTEN_PORT`, TCP, default 2234) must be reachable from
   the internet. Two peers both behind NAT cannot connect at all, so an
   unreachable client downloads from only half the network and never uploads
   to the other half.
2. **The internal port** (`INTERNAL_ADDR`) serves MCP and GraphQL without
   authentication. Bind it to loopback or firewall it to the MCP gateway.
   Metrics have a port of their own (`METRICS_ADDR`), so a scraper never needs
   this one.
3. **The library and the downloads share one mount**, so an import is a
   rename and spare copies can be binned beside the library.

[docs/deploying.md](docs/deploying.md) covers each way of running it, Windows,
the state database and its backups, and the Prometheus metrics.

## Configuration

Settings are read from the environment at start, and a missing or malformed
value fails startup. The ones most installs set:

| Variable | Default | |
|---|---|---|
| `SEAL_KEY` | required | 32 bytes, base64. Seals the Soulseek credentials at rest. |
| `SLSK_USERNAME`, `SLSK_PASSWORD` | none | The account to log in with at start. Credentials entered in the web UI replace them. |
| `LIBRARY_DIR` | `/music` | Where imports are filed. Must exist at start. |
| `STAGING_DIR`, `COMPLETE_DIR` | `/data/incomplete`, `/data/complete` | Downloads in progress, and finished downloads waiting for import or review. |
| `STATE_DIR` | `/data` | The database and caches. |
| `LISTEN_PORT` | `2234` | The peer port. |
| `OIDC_ISSUER`, `OIDC_CLIENT_ID`, `OIDC_CLIENT_SECRET` | none | Sign-in for the web UI; required unless `UI_INSECURE_NO_AUTH=1` with a loopback `UI_ADDR`. |
| `PUBLIC_URL` | `http://127.0.0.1:8080` | The web UI's address, for the sign-in redirect. |
| `DISCOGS_TOKEN`, `ACOUSTID_CLIENT` | none | Turn on Discogs matching and AcoustID fingerprinting. |

Every setting, with the reasons behind the defaults, is in
[docs/configuration.md](docs/configuration.md).

## Security

- Every web UI route except sign-in, the health probe and static assets is
  behind the session layer, which wraps the router whole.
- State-changing UI requests must carry Datastar's request header, which a
  cross-site form cannot set.
- Peer-chosen strings (user, room and file names, messages) reach the server
  in form fields, and folders as base64 keys, never interpolated into a
  Datastar expression. The CSP forbids inline scripts and styles.
- Sending a message takes the same preview and confirmation tokens as the
  API; the Send button, after a confirmation, is what confirms.
- File names from peers never leave a job's staging directory, and the
  importer refuses paths that would leave the library.
- Credentials are sealed with XChaCha20-Poly1305 in the database and held in
  memory only as long as the session needs them to log back in.

## Why an engine of its own

Existing clients hold a thread per peer and per transfer, and answer each
search from the distributed network by scanning every shared path. On a
large library that is the part that falls over. This engine runs on one
tokio runtime with bounded queues between tasks, indexes shares by word so a
search intersects short posting lists, serves browse requests from one
pre-compressed response, and forwards distributed searches to children as
shared buffers. Memory follows active work.

It speaks the protocol as the Nicotine+ documentation describes it and is
tested for interoperability against the `soulseek-rs` client.

## Development

| Crate | What |
|---|---|
| `slsk-proto` | The wire protocol. Pure encode and decode over `bytes`, no I/O. |
| `slsk-engine` | The client: server session, peer connections, share index, transfers, distributed search. |
| `slsk-testserver` | An in-process Soulseek server for tests. |
| `seanced` | The service: jobs, import through sift, the library, GraphQL, MCP and the web UI. |

```sh
cargo test --workspace   # the network tests run real engines against slsk-testserver over loopback
just dev                 # the service on http://127.0.0.1:8090 against a local network, with no sign-in
just check               # what CI checks, bar the audit and the release builds
```

[docs/development.md](docs/development.md) covers the development loop, the
web UI's stylesheet and the load test; [ARCHITECTURE.md](ARCHITECTURE.md)
covers how the service and the web UI are put together. The Pulumi package is
documented in [deploy/pulumi/README.md](deploy/pulumi/README.md).
