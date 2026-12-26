# The web UI

The web UI reaches everything GraphQL and MCP do, so a phone is a full client.
This page describes how its pages behave; how they are built is in
[ARCHITECTURE.md](../ARCHITECTURE.md), and the Library page is described with
the rest of the library in [library.md](library.md).

## Pages and live updates

Each page has its own address, and the server draws that page whole around a
shared layout, so a link or a reload costs one request and nothing for the
other pages. Datastar then patches parts of it in place, and a live stream
updates only what that page shows. Each action calls the same Rust the
GraphQL resolvers call. Buttons show busy while their request is in flight and
then the server's answer, never a guess. Anything that changes the library or
reaches other people (binning, re-filing, enriching, banning, sending a
message) asks first, and library changes show exactly what they will do before
they do it.

The live stream is driven by what changes, never by a timer: a database write
to a table a page shows, a stage an import reaches, or the engine's signal for
a transfer changing state, queue place or measured rate, a search spending the
hourly budget, or the distributed network gaining or losing a parent or child.
It redraws only the parts those touch, at most four times a second, and sends
a part only when it differs from what was sent; on the Downloads page a card
that changed is sent alone. Between patches the browser moves bars, transfer
rates, times left and countdowns from the measurement each patch carries
(bytes, total, rate, and when it was read), with one animation-frame loop that
runs only while something moves and the tab is visible. It never draws past
the total or more than two seconds past the last measurement, so a stalled
peer shows as stalled. Countdowns (a put-off import's next try, a MusicBrainz
wait, the next free search) are sent as deadlines.

## Notifications

The bell on every page counts what waits for a person, and opens a drawer that
lists it: unread private messages, albums that need a choice of release or a
check of their quality, downloads that failed with no copy left to try, wishes
that found copies, and the account being signed in elsewhere or refused. The
list is read from what is so, so an entry goes once it is dealt with, wherever
that was done. A failed download, a wish and a message can also be dismissed; a
download that fails again is listed again. The checks some sharers send ("type
ABBCCC in this chat") are answered by the service and listed nowhere, and one it
cannot answer is listed as such. A damaged copy is no failure while another is
being looked for.

What comes onto the list is told once, a second and a half later, so that a
message read as it arrives is not. A browser with a page in view shows it as a
toast. One without is sent it by web push, if that is turned on for it in
Settings, which also has what each browser is sent. A browser that lost its
connection with a page in view is sent what still waits about a minute later.

| | Listed | Toast | Push |
|---|---|---|---|
| A private message | Yes | Yes | Yes |
| An album needs a choice or a check | Yes | Yes | Yes |
| A download failed | Yes | Yes | Yes |
| A wish found copies | Yes | Yes | Yes |
| The account was signed in elsewhere, or refused | Yes | Yes | Yes |
| An album was filed | No | Yes | Off until chosen |
| Somebody said the account's name in a room | No | Yes | Off until chosen |

Web push needs the UI to be served over HTTPS. An iPhone or iPad allows it once
séanced is added to the Home Screen and opened from there. It outlasts the week
that a sign-in does, and ends for a browser as it signs out. Settings also lists
the other browsers that are sent notifications ("Safari on iPhone") and can stop
any of them, as for a phone that was lost. A browser is told apart by its session, so where sign-in is
off (`UI_INSECURE_NO_AUTH`) all of them count as one.

## Downloads and jobs

Downloads (`/`) lists every job with what it is doing (the stages are listed
in [importing.md](importing.md)) and the actions its state allows: choosing a
candidate in review, importing a suspect album anyway or moving to the next
copy, skipping files, marking a scam. A purchase link pasted there is
imported as any other album is. Each job's page (`/jobs/<id>`) shows its
source, the other copies found and its history, and stays readable after the
job is removed.

## Search

Each search opens a tab on the Search page, so a run of searches can be read
one at a time without losing the earlier results. Tabs are kept in the
database with the best 500 folders each search found, so they survive a
reload or a restart; the address names the tab and how many results are shown
(`/search?tab=12&shown=200`). `/search?q=…` opens a tab for each line of `q`
and moves to the first, which is how "Search several at once" works: paste one
album per line and every search is queued behind the pacing described in
[sharing.md](sharing.md). Searching words already open in a tab returns to it.

Results say when they were searched, and after ten minutes, when the service's
reuse of identical searches has lapsed, they are marked stale; until then
reloading, reopening or showing more spends nothing from the hourly budget.
"Search again" asks the network afresh at any time, skipping that reuse. Kept
results can be hours old, so once drawn the server is asked whether each peer
is online, away or offline. Pinned tabs survive "Close unpinned", and the
oldest unpinned tabs past a hundred are closed as new ones open. Results are
regrouped at most once a second and drawn a hundred folders at a time, since a
generic query draws thousands; links to a user's shares open in a new tab so
the results stay put.

## Activity

The Activity page shows what other users do with the shares: who is browsing
them and which folders they open, the searches that reach the client that its
shares answer (with how many files, and whether the distributed network
relayed them), and uploads starting and ending, each as it happens. Below it
are the last week's trends: the most searched words, those searched for that
the shares never answered (worth a wishlist entry), the folders most opened or
downloaded from, and people who came back on more than one day.

Browses, opened folders and answered searches are kept a row each for 90 days.
The distributed network relays many searches a second, so every search is
otherwise only counted by its normalised words per hour, held in memory for
the hour and written as that hour's thousand most searched when it ends. The
trends read per-day totals kept as rows are written, so the page draws in
milliseconds however busy the network is. A visitor is someone who browsed,
opened a folder or downloaded on more than one day, since matched searches
arrive from everyone the distributed network reaches. GraphQL has the same:
`shareActivity`, `shareLog` and `shareTrends`, for an assistant asked what
people have been looking for lately.

## Browse

Browsing shares, a peer's or this client's own (the library as peers see it,
read from the share index rather than over the network), works like Finder's
list view. The folder in the address is the open one; the folders in it expand
in place, and the expanded set is in the address too, relative to the open
folder (`open=Album&open=Album/CD1`), so a reload, a shared link or back and
forward draw the same tree. Moving into a folder keeps what was expanded below
it, and moving up leaves the way back down expanded. Every folder and file in
the tree has its own download button; a folder downloads as one job per album.
Each folder draws 500 rows at a time, with "Show more" adding a page that the
address also records. A peer sends its whole share list at once, so it is
fetched once, kept for ten minutes, and every step through it after that is
local.

## Profiles

Every username in the UI links to that user's profile
(`/profile?username=…`). The server answers for their status, what they share,
their average speed and their interests within a few seconds; the
description, picture, upload count and queue come from the peer itself, which
needs a connection to them and fails when they are offline, so the server's
part is drawn first and the peer's follows. A peer's answer is kept for ten
minutes, which is also where its picture is served from.

The Profile page on its own shows this account's profile as peers see it, with
the shares and lifetime upload and download totals, and edits the description
and picture. Both are kept in the database per account and set on every login,
replacing `DESCRIPTION` once saved. A picture is scaled to fit 512 pixels and
kept as a JPEG, since it travels whole in every answer to a peer who asks.

## Bans

A peer can be banned from the Bans page or wherever it is shown: its profile,
its shares, a job's page and a search result. A banned peer is not served,
and is never taken as a source.

Bots on the network often take names from a scheme, a word and a run of
digits, faster than they can be banned one at a time. The Bans page also
bans by pattern: a regular expression matched against every name, case
ignored, so `^bot\d+$` bans `bot123` and `BOT9` but not `robot123x`. Patterns
saved here are kept per account; those the deployment sets in `BAN_PATTERNS`
are listed beside them and removed there. A pattern that would match every name,
such as `.`, `\w` or `bot|` with its alternative left empty, is refused. A
peer banned by a pattern shows as banned wherever it is named; Unban there
says which pattern holds it, since only removing the pattern lifts it.
