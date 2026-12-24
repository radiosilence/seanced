# Deploying séanced

séanced is a long-running daemon: it holds one Soulseek login, shares the
library continuously, and serves the web UI, MCP and GraphQL, and metrics on
three ports. The README runs the container; this page covers each way of
running it and what each needs.

## Ways to run it

- **Container**: `ghcr.io/radiosilence/seanced`, a static binary on
  `scratch`, for amd64 and arm64, running as uid 1000 unless told otherwise.
  [`deploy/compose/docker-compose.yml`](../deploy/compose/docker-compose.yml)
  runs it with its state in a directory beside the compose file.
- **systemd**: the same binary is attached to each release as
  `seanced-linux-<arch>.tar.gz`;
  [`deploy/systemd/seanced.service`](../deploy/systemd/seanced.service) runs it
  confined to the media and state directories.
- **Kubernetes**: [`deploy/pulumi`](../deploy/pulumi/README.md) is a Pulumi
  component (`@radiosilence/seanced-pulumi`, at the image's version) with
  local volumes pinned to the node holding the media drive, a NetworkPolicy
  confining the service, and a UPnP mapper for the peer port.
- **Windows**: `seanced-windows-amd64.zip` on each release, built and tested
  in CI but run by its users rather than the maintainer, so Windows-only
  problems need a Windows user to reproduce them. See [below](#on-windows).

## What every host needs

1. **The peer port** (`LISTEN_PORT`, TCP) must be reachable from the
   internet. Two peers both behind NAT cannot connect at all, so an
   unreachable client can only download from the half of the network that is
   reachable, and uploads to the other half never happen.
2. **The internal port** (`INTERNAL_ADDR`) serves MCP and GraphQL without
   authentication. Bind it to loopback or firewall it to the MCP gateway;
   never publish it.
3. **The library and the downloads in one mount.** An import moves files from
   the download directory into the library, and a move is a rename only
   within one mounted filesystem: two bind mounts of the same disk, two
   Docker volumes, or two systemd `ReadWritePaths` entries are two mounts,
   and every import becomes a copy. Spare copies are binned to
   `<library>-bin`, beside the library, so the library's parent must be
   writable too, which a mount of the library alone at `/music` in a
   container does not give.

Open files: every peer connection is a socket, and a well-connected client
holds hundreds. Raise `LimitNOFILE` or `ulimit -n` above the default 1024.

## Peers behind a proxy

Behind a proxy that hides peers' source addresses (Docker's userland proxy,
Docker Desktop), every peer arrives from one address and the per-address
connection limit applies to all of them: raise `MAX_INBOUND_PER_ADDRESS` to
`MAX_INBOUND_CONNECTIONS`.

## On Windows

The defaults are Linux paths, so set `LIBRARY_DIR`, `STAGING_DIR`,
`COMPLETE_DIR` and `STATE_DIR`; unset, `/music` means `\music` on the current
drive. Bind `UI_ADDR`, `INTERNAL_ADDR` and `METRICS_ADDR` to `127.0.0.1`: a
native process listens on the LAN once the firewall prompt is allowed, and the
internal port has no authentication. For use on one machine,
`UI_INSECURE_NO_AUTH=1` with a loopback `UI_ADDR` stands in for OIDC. The
executable is unsigned, so SmartScreen asks before the first run.

Ctrl-C stops it cleanly. Closing the console window starts the same shutdown,
but Windows ends the process after about five seconds, which can cut an
import short. Running it as a Windows service, and antivirus holding newly
downloaded files open (which delays tidying the download directory, not the
import), are outside what is tested.

## State

Everything that must survive a restart is in `STATE_DIR/slsk.db`, a SQLite
file, beside the library index (`library.db`), the importer's cache and
`covers`, a small copy of each album's cover that has been shown in a list,
around 10 kB each, made again if it is deleted (`covered.json` has when covers
were last set). Keep the directory on a local disk: SQLite over a network
filesystem loses its locking. One process holds one Soulseek login and is the only writer, so a
database server would add a process, a password and a network hop without
taking any load off. The file is opened once: reads go through a pool of
read-only connections, which WAL lets run beside a write, and every write
through a single connection, so writes queue in the process rather than
contend for SQLite's lock. Each connection runs on its own thread, so no query
holds an async worker. Hot queries are checked against `EXPLAIN QUERY PLAN` in
the tests, so one that stops using its index fails rather than slows down.

To back it up while running, `sqlite3 slsk.db ".backup slsk-copy.db"`; copying
the file alone can catch a write half-done. Encryption at rest belongs to the
disk the state directory is on.

Stopping waits for an import in progress, since moving an album into the
library is not atomic, and for changes to the library asked for over MCP or
GraphQL, which nothing takes up again; the web UI and MCP stay up through the
drain. A run started on the Library page goes on after the restart. Pages left
open are let go once it is over, and find the service again by themselves; any
other request still under way then has five seconds. Give the process time to
stop (the Pulumi component allows ten minutes).

## Monitoring and security

The metrics are described in [monitoring.md](monitoring.md), and what each
listener admits in [security.md](security.md).
