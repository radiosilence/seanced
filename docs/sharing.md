# Sharing back

Soulseek works because people share what they download. séanced is built to
give back at least as much as it takes, and its defaults reflect that.

- **Everything is shared, all the time.** The library it files albums into is
  shared by default (`SHARE_DIRS` defaults to `LIBRARY_DIR`), so every album it
  fetches becomes available to others. As a daemon holding one login, it
  serves the shares at any hour, not only while someone is at a keyboard.
- **Upload limits are generous.** 500 upload slots and no upload speed limit
  (`UPLOAD_SLOTS=500`, `UPLOAD_LIMIT=0`, where 0 means unlimited). Uploads are
  served round-robin, one file per user at a time, so many people are served
  at once. Each user may queue up to 2,000 files or 50 GiB.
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

Lowering these defaults (fewer slots, a speed limit, a smaller share) reduces
what the client gives while leaving what it takes unchanged. Change them only
when the host cannot sustain them.

The peer port matters as much as the defaults: two peers both behind NAT
cannot connect at all, so a client whose `LISTEN_PORT` is unreachable from the
internet never uploads to half the network.
