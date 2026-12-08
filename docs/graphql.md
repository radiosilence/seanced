# The GraphQL API

Everything the web UI does goes through the same calls the GraphQL API makes,
so anything a person can do from a page, a script can do from GraphQL.

## Endpoint

`POST /graphql` on the internal listener (`INTERNAL_ADDR`, default
`0.0.0.0:8081`), with a JSON body of `query` and optional `variables`:

```sh
curl -s http://127.0.0.1:8081/graphql -H 'content-type: application/json' \
  -d '{"query":"{ status { state username sharedFiles } }"}'
```

The listener has no authentication: the Soulseek account is the one
configured, and nothing a request carries changes it, but anyone who reaches
the port drives the client. Keep it on loopback or behind a proxy that
authenticates its callers ([security.md](security.md)).

## Schema

`seanced schema` prints the schema as SDL, with every field documented; in a
container, `docker run --rm ghcr.io/radiosilence/seanced:v0 schema`. The
fields' descriptions are the reference; this page covers the shape.

- **Queries** read the session (`status`, `tagger`), the network (`search`,
  `browse`, `userInfo`), jobs (`jobs`, `job`, `jobTracks`, `compareRelease`,
  `triage`), the library (`libraryAlbums`, `libraryTracks`, `albumArt`,
  `duplicates`, `refilePlan`), activity on the shares (`shareActivity`,
  `shareLog`, `shareTrends`), transfers, chat, the wishlist, bans and
  `banPatterns`.
- **Mutations** fetch (`grab`, `importUrl`, `downloadFolder`,
  `downloadFiles`), settle jobs (`resolveJob`, `importAsIs`, `approveJob`,
  `nextSource`, `retryJob`, `skipJobFiles`, `editJobTracks`, `finishDownload`,
  `markScam`),
  correct the library (`reimportAlbums`, `modifyAlbums`, `editTracks`,
  `refile`, `creditArtists`, `enrichLibrary`, `binDuplicates`, `binAlbums`,
  `setAlbumArt`, `removeAlbumArt`), and act on the network (messages, rooms,
  buddies, bans and ban patterns, wishes, upload slots and limits).

## Fetching an album

```graphql
mutation { grab(query: "boards of canada twoism") { id status title } }
```

`grab` searches, picks the best lossless copy from a peer with a free slot,
keeps four fallbacks and returns a job. Asking again for the same query within
a day returns the same job, so a call that timed out can be repeated. Poll
`job(id)` until `status` is `imported`, `review`, `suspect` or `failed`:

```graphql
query ($id: ID!) { job(id: $id) { status error candidates { releaseId distance } } }
```

A job in `review` downloaded but matched no release closely enough: pick one
of its `candidates` with `resolveJob(id, releaseId)`, move to the next copy
with `nextSource(id)`, or file the files by their own tags with
`importAsIs(id)`. A job `waiting` on MusicBrainz may carry Discogs'
`candidates` too, and takes the same `resolveJob`. A job in `suspect` failed the transcode check; `analysis`
has the evidence. [importing.md](importing.md) describes each state.

## Writes that preview

The library mutations that change files take `preview: true`, which returns
what they would write and changes nothing, so a client can show the change
before making it. Applied, each runs in a task of its own: a request that
times out does not stop a write part way through an album.

## Searches are rationed

Every search is relayed to thousands of peers, so `search`, `grab` and the
wishlist share one budget: a burst of four a second apart, then one every
three seconds, and `SEARCHES_PER_HOUR` (600 by default) in any hour. Past the
budget a search is refused with when the next is free. The same words
searched again within ten minutes reuse the earlier answers.
