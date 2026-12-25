# Development

How to run the service while working on it, how the web UI's stylesheet is
built, and the load test. How the code is put together is in
[ARCHITECTURE.md](../ARCHITECTURE.md); the repository's conventions (changelog
fragments, releases, CI) are in [CLAUDE.md](../CLAUDE.md).

## The crates

| Crate | What |
|---|---|
| `slsk-proto` | The wire protocol. Pure encode and decode over `bytes`, no I/O. |
| `slsk-engine` | The client: server session, peer connections, share index, transfers, distributed search. |
| `slsk-testserver` | An in-process Soulseek server for tests. |
| `seanced` | The service: jobs, import through sift, the library, GraphQL, MCP and the web UI. |

The Pulumi package that deploys it is in `deploy/pulumi` and documented in
[its README](../deploy/pulumi/README.md).

## Tests

```sh
cargo test --workspace
mise run check   # what CI checks bar the audit and release builds
mise run fast    # what the pre-push hook runs
```

The network tests run real engines against `slsk-testserver` over loopback,
so nothing outside cargo is needed.

## Running it locally

`mise run dev` runs the service on http://127.0.0.1:8090 (`DEV_PORT` moves it, and
`DEV_NETWORK` its Soulseek network, so two checkouts can run side by side)
against the same test server, with no sign-in, so the web UI can be worked on
without a Soulseek account. It writes a few short FLACs of noise with ffmpeg
into a library and onto one sharing peer, `dev-sharer`, so the library has
albums and a search for "fetch me" or "debut" finds something to download.
[`sdo dev`](https://github.com/radiosilence/sando) compiles the stylesheet and the
service again when a file changes and shows the result in the open pages, with a
compiler's error over them until it is fixed. It stops the service before starting
the next (`overlap` in `Sando.toml`), and requests wait in between. Everything lives
in `.dev/`, which can be deleted to start again.

## The web UI's markup and stylesheet

The web UI is drawn with the kōan web kit,
[koan-kit-web](https://github.com/radiosilence/koan/tree/main/koan-kit-web),
shared with koan and the other web UIs so they look and read alike. Its
components write the markup for buttons, forms, fields, statuses, meters,
notices, sheets and the page's head, with their accessibility and Datastar
wiring, so the templates do not repeat it: a button that posts is busy for
exactly as long as its own request runs, and a question before a change is
asked in the page's one `kit::Confirm`, whose action's handler closes it. A
form with several actions gives each its own button that sends the form's
fields to its own URL, so Enter and `required` keep working and only the
pressed button spins; links that move within a page load in place, with the
address and history following; controls in a row or toolbar take the kit's
compact size rather than restyling.

All markup comes from the templates under `crates/seanced/templates/`, one
directory per page, and the kit's components. A view embedded in another is an
`askama_datastar::Html`, so nothing is spliced with `|safe` and nothing is
escaped by hand. A test renders every page and stream with markup in every
field a person or peer controls and fails on anything escaped twice or not at
all.

Layout is Tailwind v4 utilities in the templates, and `crates/seanced/styles/`
holds only what is séanced's own. The kit removes Tailwind's palette, radii,
shadows and type sizes, so such a class compiles to nothing; `mise run kit:check`
reports any in the templates or `src/`, and CI fails on one. `mise run web:css` finds
the kit crate's source through `cargo metadata`, so the stylesheet comes from
the same kit release as the markup, links it as `styles/kit`, runs kit-check,
and compiles the sources with the tailwindcss CLI pinned in `mise.toml` into
`crates/seanced/assets/app.css`. That file is committed because the binary
embeds it, so building needs no Node or Tailwind; the font is served from the
crate. Run it after changing a template's classes or moving to another kit
release; CI fails when the stylesheet is stale.

## Load

`cargo test --release -p slsk-engine --test load -- --ignored --nocapture`
queues 40,000 transfers at once in each direction through real sockets: one
client downloading 1,000 files from each of 40 peers, and one library serving
1,000 files to each of 40 clients, every byte checked on arrival
(`LOAD_PEERS`, `LOAD_FILES` scale it). Each half takes about two minutes;
[benchmarks.md](benchmarks.md) has the measured results.

`cargo test --release -p seanced live_stream_cost -- --ignored --nocapture`
measures what the Downloads page's live stream costs while fifteen albums
download at once: its bytes a second before and after compression, its events
a second, and the CPU it adds (`COST_SECS` sets each measuring window).
