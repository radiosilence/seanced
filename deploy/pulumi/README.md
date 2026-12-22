# @radiosilence/seanced-pulumi

A Pulumi component that deploys [séanced](https://github.com/radiosilence/seanced),
a Soulseek client and music library manager, into Kubernetes on the node that
holds the music drive. It is published at the same version as the image and
deploys that image, so pinning the package pins the build unless `image.tag`
names another.

It depends on `@pulumi/kubernetes`, `@pulumi/pulumi` and `zod` and nothing
else, so a deployment that knows nothing of the one it was written for can use
it.

## Installing

The package is on GitHub Packages, which asks for a token with `read:packages`
even for a public package:

```ini
# .npmrc
@radiosilence:registry=https://npm.pkg.github.com
//npm.pkg.github.com/:_authToken=${GITHUB_TOKEN}
```

```sh
npm install @radiosilence/seanced-pulumi @pulumi/kubernetes @pulumi/pulumi zod
```

## Use

```ts
import * as pulumi from "@pulumi/pulumi";
import { createSeanced } from "@radiosilence/seanced-pulumi";

const secrets = new pulumi.Config("seanced");

const seanced = createSeanced(
  provider,
  "music",
  {
    mediaRoot: "/mnt/media",
    library: "/mnt/media/music",
    downloads: "/mnt/media/downloads",
  },
  {
    hostname: "seanced.example.com",
    node: "media-host",
    oidc: { issuer: "https://auth.example.com", clientId: "seanced" },
    oidcClientSecret: secrets.requireSecret("oidcClientSecret"),
    sealKey: secrets.requireSecret("sealKey"), // openssl rand -base64 32
  },
);
```

The namespace must exist. The component creates no Ingress and registers no
OAuth client: it returns what the deployment should publish and register, so
those stay with whatever manages the cluster's routing and identity.

- `routes`: the hostname to route to the `slsk-service` Service (port 80, the
  web UI).
- `oidc`: the client to register with the issuer, with its redirect URI
  (`https://<hostname>/auth/callback`).
- `internal`: the in-cluster URL of the unauthenticated MCP and GraphQL port,
  with the paths `/mcp` and `/graphql`, for the MCP gateway.
- `deployment`: the service's Deployment.

## Configuration

The third argument is checked against `SeancedConfSchema`:

| Field | Default | |
|---|---|---|
| `image` | this package's release | `repository` and `tag`. Images built on main are tagged with their commit's full SHA, so `tag` can run a build before it is released. Such a build may migrate the database past what the last release opens. |
| `mediaRoot` | required | The media drive's mountpoint, mounted whole as one local volume, so the library and the downloads are one mount and an import is a rename. The service refuses to start while `library` is missing, which is what an unmounted drive looks like. |
| `library` | required | The library, inside `mediaRoot`. Spare copies are binned beside it. |
| `downloads` | required | Holds `incomplete/` and `complete/`, inside `mediaRoot`. |
| `shares` | the library | Directories shared with the network, inside `mediaRoot`. |
| `capacity` | `2Ti` | Nominal; a local volume has whatever the drive has. |
| `statePath` | `/var/lib/slsk` | The service's database and caches, on the node's own disk rather than the media drive, so they do not go missing with it. |
| `listenPort` | `2240` | The peer port, published on the node. Not 2234, the default every other client uses: a laptop running one on the same network would ask the router for the same forward. |
| `upnp` | `true` | Keep a UPnP forward for `listenPort` on the router. |
| `uploadSlots`, `uploadLimit`, `downloadLimit` | `500`, `0`, `0` | As `UPLOAD_SLOTS`, `UPLOAD_LIMIT` and `DOWNLOAD_LIMIT`; limits in bytes per second, 0 unlimited. |
| `network` | the service's defaults | Network limits, each optional: `maxChildren`, `maxSearchResults`, `maxSearchResponders`, `searchesPerHour`, `maxInboundConnections`, `maxInboundPerAddress`, `maxQueuedFilesPerUser`, `maxQueuedBytesPerUser`, `peerMaxJobs`, `peerMaxFiles` and `peerMaxMegabytes`, as the variables of the same names in [docs/configuration.md](../../docs/configuration.md). |
| `beetsConfig` | none | A beets `config.yaml`, mounted for the importer; the pod restarts when it changes. |
| `description` | the service's default | The user info peers see. |
| `banPatterns` | none | As `BAN_PATTERNS`, one pattern per entry. |
| `limits`, `requests` | `2` CPU, `1Gi` | Container resources. |

The fourth argument carries what is secret or belongs to the cluster:
`hostname`, `node` (the node holding the drive, by hostname), `oidc`,
`oidcClientSecret`, `sealKey`, and optionally `account` (a Soulseek login to
use at start), `discogsToken`, `acoustidClient`, and the pod and namespace
labels of the ingress controller, MCP gateway and metrics scraper that the
NetworkPolicy admits (Traefik, `app: mcp-gateway` and `app: metrics-vmagent`
by default), with `nodeCidr` for the kubelet's probes.

## What it creates

A PersistentVolume and claim for the media drive (reclaim policy `Retain`:
deleting the claim is never read as permission to touch the disk), a Secret,
the Deployment (one replica, recreated rather than surged, since two clients
on one account and one peer port would fight), two Services, a NetworkPolicy,
and, with `upnp`, the port mapper. The workloads are the app's: the
Deployments `seanced` and `seanced-portmap`, their pods, containers and `app`
labels. What the installation is reached and kept by is named `slsk`: the
`slsk-media` volume and claim, the `slsk-secrets` Secret, the `slsk-beets`
ConfigMap, the `slsk-service` and `slsk-internal` Services and the
NetworkPolicy, so renaming the app replaces none of them.

The NetworkPolicy admits the ingress controller and the node to the web UI,
the gateway alone to the internal port, the scraper alone to the metrics port,
and anyone to the peer port. Egress is the public internet only: the pod
resolves names through public resolvers, since everything it reaches
(the Soulseek network, MusicBrainz, the identity provider) is public and
nothing inside the cluster or the house is.

The UPnP mapper runs on the host network, because SSDP discovery is
multicast on the LAN, which the pod network does not carry. No NetworkPolicy
confines it there, so it can reach whatever the node can. It holds no secret
or service-account token; its loop runs as nobody with no capabilities on a
read-only root, after an init container running as root installs miniupnpc
from the Alpine mirror into a volume of its own.
