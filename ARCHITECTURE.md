# Architecture

séanced is one binary: a Soulseek engine, the jobs that carry an album from a
peer or a purchase link into the library, the library index and the actions
that correct what is filed, and three ways to drive them (a web UI, GraphQL
and MCP).
This document describes how the service is put together, and the web UI in
detail, since radiosilence's other server-rendered apps are built the same way.

## The service

`main.rs` builds one `App` (configuration, database, session, jobs, social,
library, activity) and serves it on three listeners: the web UI, an internal
listener for GraphQL and MCP, and metrics. Everything the UI, GraphQL and MCP do
goes through the same calls on `App`; none of them owns logic the others lack.

- **Configuration** is read once at start from settings named as the
  environment names them (`Config::from_env`, or `Config::from_vars` with a
  lookup of one's own, as the tests do).
- **Auth** is a session layer over the whole UI router
  (`auth::extract::require_session`), so a route added later is protected by
  construction. Sign-in is OIDC against the estate's issuer (`auth::oidc`).
- **Background work** runs in tasks the services own: `jobs` downloads and
  imports, `social` keeps rooms and the wishlist, `library` indexes the
  library, and the web UI's library runs (`web::state::library::runs`) apply
  library actions one at a time, saving each album as it finishes so a
  restart resumes them.
- **Change notification** is `live`: what changed is a `Topic`, as narrow as one
  job, and a page is woken by those of what it shows. `live/topics.sql` says what
  each database write is about, as triggers of the connection, so a write tells
  of it whichever code makes it and whatever SQLite makes of it by itself; it is
  announced once the call has ended. One task compares the engine with what it
  was and tells of what differs. What else is in memory is announced where it is
  changed. Nothing polls.
- **MCP** is two tools, the GraphQL schema and a query, so an assistant drives
  the service through the same API as anything else.

## The web UI

Server-rendered HTML, patched over server-sent events by
[Datastar](https://data-star.dev). Markup comes from askama templates and the
components of [koan-kit-web](https://github.com/radiosilence/koan/tree/main/koan-kit-web);
the glue between them is [askama_datastar](https://github.com/radiosilence/askama-datastar).

```
crates/seanced/src/web.rs                what stands around the routes: the session, assets, headers; helpers
crates/seanced/src/web/routes.rs         the router, written by sdo
crates/seanced/src/web/routes/           the addresses, each in the file named for it
crates/seanced/src/web/state.rs          what outlives a request, which every handler is given
crates/seanced/src/web/pieces.rs         a long list in pieces
crates/seanced/templates/__root/         the document, which every page extends, its status line, nav and title
crates/seanced/templates/<page>/         a page, as page.html, and what it is made of or reads in place
```

### Files

To find what answers an address, read the address. `/library` is
`routes/library.rs`, `/jobs/{id}` is `routes/jobs/$id.rs`, and `/` is
`routes/index.rs`. The names are those of askamastar's
[file convention](https://docs.rs/askamastar/latest/askamastar/reference/index.html#files),
which are TanStack Router's. A page's file has its address, what it loads and
follows, and its view. Where that is much, the folder has the rest:

| File | Has |
|---|---|
| `routes/library.rs` | the page at `/library` |
| `routes/library/-actions.rs` | what is done there: each `#[post]` below that address |
| `routes/library/-reads.rs` | what is read into the page, and its pictures: each `#[get]` that is not a page |
| `routes/library/-parts.rs` | what of the page changes on its own, as a `Part` |
| `routes/library/-album.rs` | something the others use, which has no address |
| `routes/__root.rs` | what every page has around it: the document, the nav and the status line |

`routes.rs` is the router, which `sdo` writes from these files: `mise run dev`
does so at every change, and `sdo routes` once, listing every address with its
file. CI fails if it is not what the files say. A larger limit on a body is a
`pub fn layer` in the file whose actions need it.

A name that begins with `-` is in no address. Any of these may be a folder of the
same name, as the Library's actions and reads are. What more than one page posts
to has a file for its own address, with the button that posts it:
`routes/peers.rs` has Ban, and `routes/buddies.rs` who is a buddy. Templates have
the same names, so `routes/jobs/$id.rs` draws `templates/jobs/$id/page.html`.

Nothing in `routes/` outlives a request. What does is in `state/`: the library's
runs, the lists and covers kept of it, the searches, and what peers have
answered.

### Pages

The pages are drawn by [askamastar](https://github.com/radiosilence/askamastar).
A page's address is a struct (`#[get("/wishlist")]`), `load` reads
what the page shows into a `#[view]`, and `changes` says when to read it again.
There is no stream module, no patch and no signal: a page follows its own
address, is drawn again when a topic it follows changes, and is sent the
elements that differ by their `id`, so a row that can come, go or change needs
one (`wish-<id>`). Its template extends `__root/frame.html`, whose `#kept` element
holds what belongs to the browser: the question being asked, the flash and the
server's clock. A preview or a form read into the Library is in such an element
too, so it outlives the page being drawn again.

What changes more often than the page around it is a `Part`, which is loaded,
drawn and sent by itself. The status line and the nav are parts, so no page
follows the engine or the unread messages for them. Downloads follows which jobs
there are and their status, which is what places each in its list; each job's
card follows that job and reads it alone; and what the card says of the bytes
arriving is a part of the card, read from the engine's memory
(`jobs::progress`), so a download that moves asks nothing of the database.
The Library's run panel is a part, drawn as each album is done, while the list
under it is loaded once, as the run ends: `Library::quiet` keeps the index's
changes from being told until then.
`web::tests::cost` tests that each asks for no more than this. A part is loaded without its page, so one that only some
people may see has to check that itself; every page here is behind the session
layer and shows everyone the same.

A part follows everything it shows, and its key holds what it takes to follow
and load it. One a page has read with others, in one query, is made with
`into_live`, never with a query for each; one that reads memory, or that every
page has, with `live`.

What waits for a person is worked out once for every page, by `state::notices`: it
reads what waits from the database and the engine at each change to them, keeps
it in memory for the bell and the drawer, and has no table of its own, so nothing
there can disagree with what is so. What is new on it is told once it has waited
long enough for a page to have read it: to the browsers that are looking as news,
which a part draws as toasts, and to the others that subscribed by web push. A
browser is looking for as long as it follows a page, since a page lets go of its
stream as its tab is hidden (`notices::looking`); so the server decides between
the two, and a push is never sent that the browser would have to keep quiet
about, for which Safari ends a subscription. A layer counts the streams, as a page
that is only loaded may never be shown. One that has just let go of its last
page is waited for before it is sent a push, since it may only be on its way to
another. One that had a page in view and is not heard from again, by when that page
had to connect anew, had lost its connection, and is sent what still waits then.
What waited before the service started is listed and not told, whenever its
account signs in. Every handler knows its browser by the `Visitor` it is given,
which is `UiState` and the session's hash.

An action is a struct too (`#[post("/wishlist/add")]`), registered with
`.handle()`. It redirects to a page or answers `Back`, to the one it was asked
for on, which shows the change; where nothing there would, it says what it did
with `said`. One that is not done answers `web::Refused`: why, in words the page
says in the question the action was asked by, or else as a flash; or what it asks
first, as a large download does. Handlers
write no flash and close no question themselves, except at the end of a stream,
as a run over the library is. It works without scripts and checks for itself
that the POST came from this site. The profile's picture and an album's art
come as multipart, which the handler reads itself. An action whose fields are not known ahead, as the tags of each file of an
album are not, has its path alone in its struct and reads the body itself; so
does one a list's selection is sent to. A kit button posts signals and not a
form, so what it posts to has every field in its path, or it `sends` a form. An
open page shows a change only if something announces it: a trigger in
`live/topics.sql` for a write to the database, `live/engine.rs` for the engine,
and for what else is in memory the `write` of the `live::Watched` that holds it, or
`live::changed` where nothing does.

What a page is made of is read through `web::read`: if that fails, an open page is
left as it is and asks again. Where the page has something to say without it, its
view holds the `Result`, and the template says why in its place.

An open page runs its `load` at every change to what it follows, up to four
times a second, so `load` reads from memory or an index. As a page opens it is
loaded once, and what it was loaded with is kept for its stream for ten seconds,
so a `Cx` holds no connection to the database. A page takes under half a
millisecond, or two for triage's two thousand rows or a long list of albums.
What costs more is kept by what owns it, as `Activity::week` keeps the week's
totals for a minute and `state::library::shelf::Shelf` a list until the index changes
and an open album until its files do, both as they were for as long as a run
goes over the library. What takes longer than a page should wait, as a large
library's list or an album's art does, is worked out beside it: the page is
drawn without, and again once it is there.
`web::tests::cost::page_load_cost` measures each page.

A phone given thousands of rows at once hears no tap until it has laid them out: a
peer's folder of 5,000 took a slowed one over four seconds. So a long list is drawn
in one of two ways.

One that has an end is whole on its page: the Library's, and a folder in Browse
or what a filter finds in it. The page opens on the head of it, and the rest
follows by itself in pieces, put in between frames (`web::pieces`, askamastar's
`rest`). The browser passes over the pieces out of sight, and goes by the height
that the template gives them until it has drawn them. The link to all of the
list has a version, made of all that is drawn in it, by which an open page asks
again and is sent the pieces that differ. For few to differ, a row of the
Library stays in its piece while others come and go, which also keeps what is
ticked in it (`pieces::cut`), and it does not say what else is open: an album or
a folder is opened by a button of a form outside the list, which holds the rest
of the address. That button is a plain one until it is pressed, when the frame
makes it a submit: Chromium goes through a form's fields for each submit put in
the page, which for thousands of rows is most of the time they take. The link
also names the list (`data-list`), by its address without what is open, for it
to stay where it is as something opens. A peer's folder has as many rows as the
peer says, so from 5,000 on Browse has a "Show more", and its pieces are counted
from the start for those that are there to stay.

An album in a list has its cover beside it (`state::library::small`), which costs the list
nothing to draw: the row has only an address, by the album's key, and the browser
asks for the covers it comes near. Most covers are inside the music, and some are
4000 pixels on a side, so the first to ask has it read and shrunk, a few at a time
and within a limit of memory, and it is kept in `STATE_DIR/covers` for as long as
the files beside the music stay as they were. One that cannot be read is logged and
not kept, and is asked for again some minutes later. A browser shows the one it has
while it asks whether that has changed. The address has a version, of when the music
or a cover set here was last written, for a page already open to ask for the new
one. The latter is kept in `STATE_DIR/covered.json`, since going back to an earlier
version would show the picture the browser has from then.

One without an end, or whose rows each cost a query, grows: the history of downloads
and of uploads, and what a search finds. Its "Show more" is a `more`, which is
followed as it comes near. Above other things, as the albums of a run are, it is a
`stay`, which is pressed, or nobody would get past it. A folder expanded in Browse
has its first 200 rows and a link to open it: growing there would move what is being
read beneath it.

An open page holds about 2 MB once something on it has changed, more than half of
it brotli's window over what it was sent; with gzip it would hold 1.1 MB. Few
pages are open at a time, and brotli sends them a fifth to a third less than gzip.

A question to a peer or the server (a share list, a profile, whether a user is
online) is asked through `state::peers::Peers`, an `Asked` per kind of question:
once, however many pages want it, and its answer, a refusal included, is
remembered. `load` asks, and `Asked` announces the topic `Peer(username)`
when the answer lands. An answer from a peer lapses some minutes after a page last showed
it, so an open page never asks a peer twice, and a good one stands if they do
not answer again; the server's lapse by age, and the
old one stands while it is asked again. Refresh forgets an answer, and the pages
showing it ask again. A search is likewise run by the server: `load` starts one
that has not finished, or joins it, and what it hears announces `Heard`, which
only the results on the page follow.

What askamastar cannot express is fixed there and released, not worked around here.

Only a POST's answer brings its words to the page, so what a `#[get]` loads
into a page draws its own error, where it would have been. The frame's flash
region says that a request failed when its answer does not say why, that the
server cannot be reached, and sends an ended session to the sign-in page. A page
for something that is not there answers with `instead`, as a job's does.

### Templates and markup

Every view is a struct deriving `Template` with a file under `templates/`;
there are no inline template sources. A view embeds another as
`askama_datastar::Html` (rendered with `Draw::draw`), which askama writes as
markup, and escapes every other value. Nothing builds markup with `format!`,
nothing calls `Html::trusted`, and no template uses `|safe`. A wrapper is a
template, or a kit component with a slot (`{% filter kit::wrap(…) %}`).

Datastar expressions are constants. A value that differs per row goes in a
`data-*` attribute, escaped, and the expression reads `el.dataset`.

### Ids

An open page is sent the elements that differ by their `id`, so an element that
comes, goes or changes on its own has one, named after what it shows
(`job-<id>`, `wish-<id>`, `r<key>` for an album). So does a line that changes
above a long list, since what has no `id` is sent with everything in the element
around it that has. An album's detail is a slot
named after its path, `a<key>`, and what is read into it after the slot:
`-art`, `-retag`, `-edit`, `-preview`. Forms carry an id where something outside
them names them: `kit::Button::sends`, or an input's `form=`. The Library's list
is a form, and a browser drops a form within a form, so what an open album's
buttons send stands after the list.

### The kit

Every control, status, meter, notice, flash, empty state, disclosure, row of
tabs, list of values a peer or a file chose, instant and question is a
koan-kit-web component, as is the top bar; templates add layout
utilities only. Instants are `kit::Time`, drawn by the browser in the
reader's zone, with relative times kept current there.
Buttons that send requests are busy for exactly as long as their own request
runs, grouped by `busy_key` where several act on one thing. A link shows only
that it is pressed, but for those in the top bar, the tabs among them: they show
a wait once their page has taken a quarter of a second. A link elsewhere whose
page can be slow goes in an element with the kit's class `waits`; no page needs
one, since none waits for a peer before it is drawn. Disclosures that
read their content when opened use `kit::Disclosure::loads` and are answered
with `kit::Disclosure::fill`. What the kit cannot yet express is tracked on
radiosilence/koan#2365.

### The guard

`web::tests::escaping` builds the real service against the in-process test server
(`web::tests::fixture`), fills every field a person or peer controls with
markup-shaped text, and requests every page (whole, in place and as it
follows changes) and every region read in place through the router with
`askama_datastar::escaping::get`. `escaping::Guard`, told the hostile texts,
the templates directory and the element names the kit writes, finds what is
wrong with each answer: markup of the templates' own escaped (a fragment
spliced in as text, which shows a page of raw HTML), the text escaped twice,
or the text left as markup. Where a page shows the text, the test checks it
is there as `escaping::escaped` writes it. The seeding and the addresses are
séanced's own; a new page or field a person controls belongs in it.

Job projections and triage live in `jobs::views`, account bans in `social::bans`, and shared searches in `search`. The GraphQL adapter owns field names and ID conversion so templates can use the domain types directly.
