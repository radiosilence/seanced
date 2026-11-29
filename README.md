# séanced

séanced is a Soulseek client and music library manager that runs as a service
on a home server. It shares the library, finds and downloads albums, and tags
and files them into the library, then keeps the library in order. It is driven
from its web UI, its GraphQL API, or an assistant over MCP.

## Why

- **A full Soulseek client in the browser.** Search, downloads, uploads,
  chat, the wishlist, browsing shares and profiles, from a phone or a desk.
- **Albums, not files.** Asked for an album, it picks the best lossless copy
  from a peer with a free slot and moves to another peer if that one stalls.
- **Tagged and filed.** Matches against MusicBrainz, Discogs and AcoustID
  through [sift](https://github.com/radiosilence/sift), adds cover art,
  ReplayGain, genres and lyrics, and files by your beets naming rules.
- **Transcodes caught.** A "lossless" album made from MP3s, or upsampled, is
  held for review with per-track spectrograms.
- **A library manager.** Finds duplicates and misfiled albums, re-tags,
  edits, re-files and fixes art, and shows every write before making it.
- **Driven by an assistant.** GraphQL and MCP reach everything the web UI
  does, so "grab me Twoism" is one call.
- **Shares back.** The library is shared, with 500 upload slots and searches
  rationed so an assistant cannot flood the network.
- **Built for a large library.** Its own async engine indexes shares by word
  and holds memory for active work only.

## How

It needs a Soulseek account, a Linux host with Docker, and one directory
holding both the library and the downloads, writable by you.

```sh
MEDIA=/srv/media    # holds music/ (the library) and downloads/
STATE=/srv/seanced  # the database and caches, on a local disk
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

docker run -d --name seanced --restart unless-stopped \
  --network host --user "$(id -u):$(id -g)" --env-file seanced.env \
  -e UI_INSECURE_NO_AUTH=1 \
  -e UI_ADDR=127.0.0.1:8080 -e INTERNAL_ADDR=127.0.0.1:8081 -e METRICS_ADDR=127.0.0.1:9464 \
  -v "$MEDIA:/media" -v "$STATE:/data" \
  ghcr.io/radiosilence/seanced:v0
```

Open <http://127.0.0.1:8080> on the host, or tunnel to it with
`ssh -L 8080:127.0.0.1:8080`. Forward TCP 2234, the peer port, on the router.
Keep `seanced.env`: `SEAL_KEY` seals the stored credentials.

Sign-in is off above, which the service allows only on loopback. To reach the
web UI from other devices, put it behind HTTPS with OpenID Connect sign-in
([configuration](docs/configuration.md#sign-in)), as
[the compose file](deploy/compose/docker-compose.yml) does. On Kubernetes, use
the [Pulumi component](deploy/pulumi/README.md).

To connect Claude Code, or any MCP client that speaks streamable HTTP:

```sh
claude mcp add --transport http seanced http://127.0.0.1:8081/mcp
```

GraphQL is `POST /graphql` on the same port. That port has no authentication:
keep it on loopback or behind an authenticating proxy.

## Documentation

- [Configuration](docs/configuration.md): every setting, and sign-in.
- [How a request becomes an album](docs/importing.md): the pipeline, Discogs,
  AcoustID, purchase links, the transcode check, failures.
- [The library](docs/library.md): the index and the corrections.
- [The web UI](docs/web-ui.md): the pages and how they stay current.
- [Sharing back](docs/sharing.md): the defaults that give back to the network.
- [Deploying](docs/deploying.md): compose, systemd, Kubernetes, Windows, state.
- [Monitoring](docs/monitoring.md): the Prometheus metrics.
- [Security](docs/security.md): what protects the UI, the API and the files.
- [The engine](docs/engine.md): why séanced has its own Soulseek engine.
- [Development](docs/development.md): the crates, tests and the dev loop;
  [ARCHITECTURE.md](ARCHITECTURE.md) for how the code is put together.
