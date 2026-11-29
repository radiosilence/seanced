# The engine

séanced speaks Soulseek through an engine of its own, `slsk-engine`, over the
wire protocol in `slsk-proto`.

Existing clients hold a thread per peer and per transfer, and answer each
search from the distributed network by scanning every shared path. On a large
library that is the part that falls over. This engine runs on one tokio
runtime with bounded queues between tasks, indexes shares by word so a search
intersects short posting lists, serves browse requests from one pre-compressed
response, and forwards distributed searches to children as shared buffers.
Memory follows active work.

It speaks the protocol as the Nicotine+ documentation describes it and is
tested for interoperability against the `soulseek-rs` client. The load test
in [development.md](development.md#load) puts 40,000 transfers through it at
once in each direction.
