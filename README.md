<img alt="" src="crates/seanced/assets/icon.svg" width="96">

# séanced

séanced is a Soulseek client and music library manager that runs as a service
on a home server. It shares the library, finds and downloads albums, and tags
and files them into the library, then keeps the library in order. It is driven
from its web UI, its GraphQL API, or an assistant over MCP.

## Why

- **A full Soulseek client in the browser.** Search, downloads, uploads,
  chat, the wishlist, browsing shares and profiles, from a phone or a desk.
  Downloads over 50 files show the estimated size and ask for confirmation. Search downloads count the full folder listing when the peer supplies it.
- **Albums, not files.** Asked for an album, it picks the best lossless copy
  from a peer with a free slot and moves to another peer if that one stalls.
- **Tagged and filed.** Matches against MusicBrainz, Discogs and AcoustID
  through [sift](https://github.com/radiosilence/sift), adds cover art,
  ReplayGain, genres and lyrics, and files by your beets naming rules.
- **Transcodes caught.** A "lossless" album made from MP3s, or upsampled, is
  held for review with per-track spectrograms.
- **A library manager.** Finds duplicates and misfiled albums, re-tags,
  edits, re-files and fixes art, and shows every write before making it.
- **Tells you when it needs you.** Messages, albums waiting for a choice and
  downloads that failed are listed in a drawer on every page, and reach a phone
  or a desk by web push while séanced is not open there.
- **Driven by an assistant.** GraphQL and MCP reach everything the web UI
  does, so "grab me Twoism" is one call.
- **Shares back.** The library is shared, with 500 upload slots and searches
  rationed so an assistant cannot flood the network.
- **Built for a large library.** Its own async engine indexes shares by word;
  sharing 210,000 files it idles at 281 MB, rescans in 4 s and serves the whole
  share list in 49 ms ([benchmarks](docs/benchmarks.md)).

### Compared

| | séanced | [slskd] | [Nicotine+] | [SoulseekQt] |
|---|---|---|---|---|
| Runs as a service | Yes | Yes; `--headless` drops the web UI | Partial: `--headless` runs it without the GUI | No: desktop app |
| Web UI | Yes | Yes | No: GTK desktop app | No: desktop app |
| API | GraphQL | REST (OpenAPI), API keys | Via plugins (Python, in-process) | None documented |
| MCP | Yes | No | No | No |
| Downloads the best copy itself | Yes, with four fallbacks | No (retries failed files) | No | No |
| Tags and files (MusicBrainz, Discogs, AcoustID) | Yes, through sift | Via scripts and webhooks on events | No | No |
| Transcode detection | Yes | No | No | No |
| Wishlist | Yes; can download what it finds | No ([requested][slskd-957]) | Yes; searches only | Yes |
| Upload slots and speed by default | 500, unlimited | 10, unlimited | 3, unlimited | Not documented |
| Distributed search children | Up to 25, configurable | Up to 25, configurable | Up to 10, by upload speed | Takes part; limits not documented |
| Chat (rooms, private messages) | Yes | Yes | Yes | Yes |
| Platforms | Linux (amd64, arm64), Windows (amd64), container | Linux, macOS, Windows (x64, arm64), container | Linux, *BSD, Haiku, illumos, macOS, Windows | Windows, macOS 13+, Linux (AppImage) |
| Licence | MIT | AGPL-3.0 | GPL-3.0-or-later | Free; no source published |

Checked on 29 November 2026 against slskd 0.26.2 ([README][slskd-readme],
[configuration][slskd-config], [option defaults][slskd-options], [releases][slskd-releases]),
Nicotine+ 3.3.11 ([README][np-readme], [command line][np-cli],
[defaults][np-config], [distributed children][np-proto], [wishlist][np-search],
[plugins][np-plugins]) and the SoulseekQt site ([download][sq-download],
[changelog][sq-changelog], [FAQ][sq-faq], [about][sq-about]).

[slskd]: https://github.com/slskd/slskd
[Nicotine+]: https://nicotine-plus.org
[SoulseekQt]: https://www.slsknet.org/news/
[slskd-957]: https://github.com/slskd/slskd/issues/957
[slskd-readme]: https://github.com/slskd/slskd/blob/0.26.2/README.md
[slskd-config]: https://github.com/slskd/slskd/blob/0.26.2/docs/config.md
[slskd-options]: https://github.com/slskd/slskd/blob/0.26.2/src/slskd/Core/Options.cs
[slskd-releases]: https://github.com/slskd/slskd/releases/tag/0.26.2
[np-readme]: https://github.com/nicotine-plus/nicotine-plus/blob/3.3.11/README.md
[np-cli]: https://github.com/nicotine-plus/nicotine-plus/blob/3.3.11/pynicotine/__init__.py
[np-config]: https://github.com/nicotine-plus/nicotine-plus/blob/3.3.11/pynicotine/config.py
[np-proto]: https://github.com/nicotine-plus/nicotine-plus/blob/3.3.11/pynicotine/slskproto.py
[np-search]: https://github.com/nicotine-plus/nicotine-plus/blob/3.3.11/pynicotine/search.py
[np-plugins]: https://github.com/nicotine-plus/nicotine-plus/tree/3.3.11/pynicotine/plugins
[sq-download]: https://www.slsknet.org/news/node/1
[sq-changelog]: https://www.slsknet.org/news/changelog
[sq-faq]: https://www.slsknet.org/news/faq-page
[sq-about]: https://www.slsknet.org/news/node/680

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

## Reference

Run `cargo test -p slsk-engine --test network` to check peer communication against a local test server without a Soulseek account.

- [Configuration](docs/configuration.md): every setting, and sign-in.
- [GraphQL](docs/graphql.md) and [MCP](docs/mcp.md): the API and the assistant's tools.
- [Deploying](docs/deploying.md): compose, systemd, Kubernetes, Windows, state.
- [How a request becomes an album](docs/importing.md): the import pipeline.
- [The library](docs/library.md) and [the web UI](docs/web-ui.md).
- [Sharing back](docs/sharing.md): the defaults that give back to the network.
- [The engine](docs/engine.md) and [benchmarks](docs/benchmarks.md).
- [Monitoring](docs/monitoring.md) and [security](docs/security.md).
- [Development](docs/development.md), with [ARCHITECTURE.md](ARCHITECTURE.md).

The web UI and GraphQL read the same job and transfer views so both report progress from the same byte samples.
