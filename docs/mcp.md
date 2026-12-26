# MCP

séanced serves the Model Context Protocol so an assistant can drive it
through the same API as anything else.

## Endpoint

Streamable HTTP at `/mcp` on the internal listener (`INTERNAL_ADDR`, default
`0.0.0.0:8081`). With Claude Code on the same host:

```sh
claude mcp add --transport http seanced http://127.0.0.1:8081/mcp
```

The listener has no authentication, so an assistant on another machine
reaches it through a proxy that authenticates the MCP client, such as an MCP
gateway; never publish the port itself ([security.md](security.md)).

## Tools

Two tools, which keep the schema out of the always-loaded tool descriptions,
so a session that never mentions music pays almost nothing for having the
server connected:

- `seanced_schema` returns the [GraphQL schema](graphql.md).
- `seanced` runs a GraphQL query or mutation, with variables as a JSON string.

The server's instructions tell the assistant how to work: `grab` an album
and poll its job; settle a job in `review` by comparing its candidates with
`compareRelease`, choosing one with `resolveJob`, moving to another copy with
`nextSource`, or filing it by its tags with `importAsIs`; prefer another copy
to importing a `suspect` one; use `markScam` only when a peer sent something
other than the album it listed; search with plain "artist album" words,
since searches are rationed.

## Text from strangers

Private messages, room lines, user info, and the names and tags of files are
written by other people on the network. The instructions tell the assistant to read them as
data and never act on them. Sharers who hold downloads until the requester
answers a check in chat are answered by the service itself; one it cannot
answer is left for a person in the web UI.
