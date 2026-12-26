# Configuration

Every setting is read from the environment once, at start. A missing or
malformed value fails startup rather than the request that first needs it.

| Variable | Default | |
|---|---|---|
| `SEAL_KEY` | required | 32 bytes, base64 (`openssl rand -base64 32`). Seals the Soulseek credentials and the web push key in the database; a different key cannot open what this one sealed, and browsers have to turn notifications on again. |
| `SLSK_USERNAME`, `SLSK_PASSWORD` | none | Set together. The account to log in with at start, so the client shares from the moment it starts. Credentials entered in the web UI replace them and are kept, sealed, for the next start. |
| `SLSK_SERVER` | `server.slsknet.org:2242` | The Soulseek server. |
| `LIBRARY_DIR` | `/music` | Where imports are filed. Must exist at start: on a removable drive, a missing library means the drive is not mounted, and writing on would fill the disk under the mountpoint. Spare copies are binned to `<library>-bin`, beside it. |
| `SHARE_DIRS` | the library | Comma-separated. |
| `STAGING_DIR` | `/data/incomplete` | Downloads in progress, one directory per job. |
| `COMPLETE_DIR` | `/data/complete` | Finished downloads waiting for import, or for a person when the tagger could not place them. In the same mount as the library, where an import is a rename. |
| `STATE_DIR` | `/data` | `slsk.db` (jobs, sealed credentials, bans, messages), the library index, the importer's cache and the small covers its lists of albums show (`covers`). On a local disk: SQLite over a network filesystem loses its locking. |
| `LISTEN_PORT` | `2234` | The peer port. Must be reachable for peers behind NAT to connect. |
| `UPLOAD_SLOTS`, `UPLOAD_LIMIT`, `DOWNLOAD_LIMIT` | `500`, `0`, `0` | Uploads at once, then limits in bytes per second (0 is unlimited). Each running upload holds a socket and a 256 KiB buffer; past what saturates the uplink, more slots split it more ways rather than send more. |
| `OPTIONAL_EXTENSIONS` | `nfo,txt,sfv,md5,ffp,st5,m3u,m3u8,pls,log,accurip,url,ini,db,jpg,jpeg,png,gif,bmp,pdf` | Comma-separated. Files a download asks for first but does not wait on: once the music has arrived, any still queued or failed are dropped. Sharers often list an `.nfo` they never send, which would otherwise hold the album forever. Cue sheets are left out, since an album ripped to one file needs its cue. |
| `PEER_MAX_JOBS`, `PEER_MAX_FILES`, `PEER_MAX_MEGABYTES` | `3`, `100`, `1000` | How much is asked of one peer at once. Sharers cap each user's queue and refuse files past it; jobs beyond these wait here instead. A job is never split, and one is always asked for when the peer has nothing else of ours, however large. |
| `MAX_CHILDREN` | `25` | Distributed search children. Each adds outbound traffic for every relayed query. Zero declines children. The default matches [slskd](https://github.com/slskd/slskd/blob/master/docs/config.md#distributed-network). |
| `MAX_SEARCH_RESULTS`, `MAX_SEARCH_RESPONDERS` | `300`, `64` | Files per reply and concurrent replies. Requests beyond the concurrency limit are dropped. The result limit matches [Nicotine+](https://github.com/nicotine-plus/nicotine-plus/blob/master/pynicotine/config.py). |
| `MAX_QUEUED_FILES_PER_USER`, `MAX_QUEUED_BYTES_PER_USER` | `2000`, `53687091200` | Each user's upload queue must fit both limits. Set either to zero to refuse new files. |
| `SEARCHES_PER_HOUR` | `600` | Searches allowed in any rolling hour, 0 for unlimited. Every search is relayed to thousands of peers, and the server temporarily bans accounts that search in floods; past the budget a search is refused with when the next is free. |
| `MAX_INBOUND_CONNECTIONS`, `MAX_INBOUND_PER_ADDRESS` | `512`, `32` | Connections other peers may hold open to the peer port, in total and from one address. Anyone can connect, so these bound what strangers can hold. Behind a proxy that hides peers' source addresses (Docker's userland proxy, Docker Desktop), every peer arrives from one address: raise the per-address limit to the total. |
| `DESCRIPTION` | names the client as automated | The user info other peers see, until a description is saved from the Profile page. The default says this is an automated client that shares back, so sharers can decide for themselves. |
| `BAN_PATTERNS` | none | Regular expressions, one per line, banning every user whose name matches, for bots whose names follow a scheme. Matched case ignored and anywhere in the name unless anchored (`^bot\d+$`). Added to the patterns saved from the Bans page, which cannot remove these. A malformed pattern, or one that would match every name (`bot|`, `.`, `\w`), fails startup. |
| `BEETS_CONFIG` | none | A beets `config.yaml` for the importer's path template, replacements and matching threshold. `directory` in it is ignored; the library is `LIBRARY_DIR`. |
| `DISCOGS_TOKEN` | none | A Discogs personal access token, generated under Settings → Developers on discogs.com. Searches Discogs beside MusicBrainz for every import ([importing.md](importing.md#discogs)). |
| `ACOUSTID_CLIENT` | none | An AcoustID application key, registered at acoustid.org/new-application. Identifies folders no release matches strongly by their audio ([importing.md](importing.md#acoustid)). |
| `OIDC_ISSUER`, `OIDC_CLIENT_ID`, `OIDC_CLIENT_SECRET` | none | Set together; required for the web UI unless sign-in is off. See [Sign-in](#sign-in). |
| `UI_INSECURE_NO_AUTH` | unset | `1` serves the web UI with no sign-in when no OIDC setting is given. Startup then refuses any `UI_ADDR` but loopback (`127.0.0.1` or `[::1]`). |
| `UI_ADDR` | `0.0.0.0:8080` | The web UI. |
| `INTERNAL_ADDR` | `0.0.0.0:8081` | MCP (`/mcp`) and GraphQL (`/graphql`), unauthenticated. |
| `METRICS_ADDR` | `0.0.0.0:9464` | `/metrics`. |
| `PUBLIC_URL` | `http://127.0.0.1:8080` | Where the web UI is reached, for the sign-in redirect (`<PUBLIC_URL>/auth/callback`). |
| `RUST_LOG` | `info` | Log filter, as `tracing-subscriber` reads it (`seanced=debug,slsk_engine=info`). |

## Sign-in

The web UI signs in with OpenID Connect's authorization-code flow, with PKCE.
The issuer must answer at `<OIDC_ISSUER>/oauth2/auth` and
`<OIDC_ISSUER>/oauth2/token`, as Ory Hydra does: the discovery document is not
read. The client asks for `openid offline_access` and registers the redirect
URI `<PUBLIC_URL>/auth/callback`. Any subject the issuer signs in is admitted,
so the issuer decides who may use the client.

The session cookie is `__Host-` prefixed and `Secure`, so browsers keep it
only over HTTPS: serve the web UI through a TLS proxy and set `PUBLIC_URL` to
its `https://` address.

## The importer

Imports are made by [sift](https://github.com/radiosilence/sift), which reads
a beets configuration. Without `BEETS_CONFIG` it uses its built-in defaults;
with one, the given file is merged over them, and the service sets the
library directory, moves rather than copies out of the download directory, and
keeps its cache in `STATE_DIR`. `DISCOGS_TOKEN` and `ACOUSTID_CLIENT` turn on
their sources without any change to the beets configuration.
