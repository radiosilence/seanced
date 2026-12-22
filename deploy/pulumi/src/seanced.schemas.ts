import * as z from "zod";
import { AbsolutePath, ResourcesSchema } from "./contract.ts";
import { APP_VERSION } from "./versions.ts";

export const SeancedConfSchema = z.strictObject({
  image: z
    .strictObject({
      repository: z.string().min(1).default("ghcr.io/radiosilence/seanced"),
      /**
       * The release this package was published with, unless given. Every
       * image built on main is tagged with its commit's full SHA, for running
       * a build that is not released.
       */
      tag: z.string().min(1).default(`v${APP_VERSION}`),
    })
    .prefault({}),
  /**
   * The media drive's mountpoint, mounted whole as one local volume so the
   * library and the download area are one filesystem mount: an import is a
   * rename, where separate volumes turn every import into a copy, even on
   * the same disk. The service refuses to start while `library` is missing,
   * which is what an unmounted drive looks like.
   */
  mediaRoot: AbsolutePath,
  /** The music library, inside `mediaRoot`. */
  library: AbsolutePath,
  /**
   * `incomplete/` and `complete/` for downloads, inside `mediaRoot`.
   */
  downloads: AbsolutePath,
  /** Shared with the network. Defaults to the library. */
  shares: z.array(AbsolutePath).optional(),
  /** Nominal; a local volume has whatever the drive has. */
  capacity: z.string().default("2Ti"),
  /**
   * The service's own state on the node's internal disk: its SQLite
   * database, the library index and the share-probe cache. Not the media drive —
   * this is the machine's state, and should not go missing when the drive
   * does. Created and handed to uid 1000 by an init container.
   */
  statePath: AbsolutePath.default("/var/lib/slsk"),
  /**
   * The Soulseek peer port, published on the node. Not 2234, the default
   * every other client uses: a laptop running one on the same network asks
   * the router for the same forward, and the two would take turns owning it.
   */
  listenPort: z.number().int().min(1024).max(65535).default(2240),
  /** Keep a UPnP forward for `listenPort` on the router. */
  upnp: z.boolean().default(true),
  uploadSlots: z.number().int().positive().default(500),
  /** Bytes per second, 0 for unlimited. */
  uploadLimit: z.number().int().nonnegative().default(0),
  downloadLimit: z.number().int().nonnegative().default(0),
  /** Limits on network use. One left out keeps the service's own default. */
  network: z
    .strictObject({
      /** Peers sent a copy of every relayed search, 0 to decline them. */
      maxChildren: z.number().int().nonnegative(),
      maxSearchResults: z.number().int().nonnegative(),
      maxSearchResponders: z.number().int().positive(),
      /** 0 for unlimited. */
      searchesPerHour: z.number().int().nonnegative(),
      maxInboundConnections: z.number().int().positive(),
      maxInboundPerAddress: z.number().int().positive(),
      maxQueuedFilesPerUser: z.number().int().nonnegative(),
      maxQueuedBytesPerUser: z.number().int().nonnegative(),
      peerMaxJobs: z.number().int().positive(),
      peerMaxFiles: z.number().int().positive(),
      peerMaxMegabytes: z.number().int().positive(),
    })
    .partial()
    .default({}),
  /**
   * A beets `config.yaml`, read by the importer for its path template,
   * replacements and matching threshold. `directory` in it is ignored; the
   * library is `library`.
   */
  beetsConfig: z.string().optional(),
  /** Shown to peers who ask for our user info. */
  description: z.string().default(""),
  /**
   * Regular expressions banning every user whose name matches, case ignored,
   * beside the patterns saved from the web UI.
   */
  banPatterns: z.array(z.string()).default([]),
  limits: ResourcesSchema.default({ cpu: "2", memory: "1Gi" }),
  requests: ResourcesSchema.optional(),
});

/** The environment for the network limits that are set. */
export const networkEnv = ({ network: n }: Pick<z.infer<typeof SeancedConfSchema>, "network">) =>
  Object.entries({
    MAX_CHILDREN: n.maxChildren,
    MAX_SEARCH_RESULTS: n.maxSearchResults,
    MAX_SEARCH_RESPONDERS: n.maxSearchResponders,
    SEARCHES_PER_HOUR: n.searchesPerHour,
    MAX_INBOUND_CONNECTIONS: n.maxInboundConnections,
    MAX_INBOUND_PER_ADDRESS: n.maxInboundPerAddress,
    MAX_QUEUED_FILES_PER_USER: n.maxQueuedFilesPerUser,
    MAX_QUEUED_BYTES_PER_USER: n.maxQueuedBytesPerUser,
    PEER_MAX_JOBS: n.peerMaxJobs,
    PEER_MAX_FILES: n.peerMaxFiles,
    PEER_MAX_MEGABYTES: n.peerMaxMegabytes,
  }).flatMap(([name, value]) => (value === undefined ? [] : [{ name, value: String(value) }]));

/** Every path the service uses must sit inside the one volume it mounts. */
export const insideMediaRoot = (c: z.infer<typeof SeancedConfSchema>) => {
  const root = c.mediaRoot.replace(/\/+$/, "") + "/";
  return [c.library, c.downloads, ...(c.shares ?? [])].every((p) => p.startsWith(root));
};
