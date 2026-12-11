# The library

What séanced does with albums once they are filed: the index it keeps, the
corrections it can make, and how the Library page and GraphQL make them.

## The index

sift keeps an index of the whole library, derived from the files, so the
service can answer questions about what is already there: which albums are
held twice, and which are not where the current naming rules put them (a
library filed over years by different beets configurations disagrees with
itself). Queries read the index as it stands. Refreshing it stats every file,
which takes seconds to minutes on a large library, so it runs in the
background at startup, after each import and every 15 minutes, while reads go
through a separate SQLite connection and never wait for it. Changes
(`binDuplicates`, `binAlbums`, `refile`, `modifyAlbums`, `editTracks`) refresh
first, so they act on the files as they are now.

## Corrections

`duplicates` and `refilePlan` only report; `binDuplicates` and `refile` act.
Spare copies, and whole albums `binAlbums` is given, go to `<library>-bin`,
beside the library rather than in it, so players such as Navidrome and the
shares stop seeing them and restoring one is a move back. Nothing deletes a
file.

`modifyAlbums` corrects tags on albums already filed (beets' `modify`,
`field=value`) and re-files what the change moves, so a credit settled wrongly
at import can be fixed later without touching the server by hand. Corrections
that differ per track, or span several albums, go through `editTracks` in one
call, keyed by each file's path within its album as `libraryTracks` reads it.
Every album and file is checked before anything is written, including that no
file changed since it was read; a write that fails puts back the fields
already written, except MusicBrainz artist ids cleared with a credit list.

Each import is followed by what beets' `replaygain`, `lastgenre` and `lyrics`
plugins add: loudness normalisation for players, genres from MusicBrainz, and
synced lyrics from LRCLIB. `enrichLibrary` backfills albums imported before.
`reimportAlbums` matches albums already filed against MusicBrainz (or Discogs)
again and retags them, as beets' `import -L`.

A collaboration is tagged with each of its artists (`ARTISTS`, `ALBUMARTISTS`
and every MusicBrainz artist id, as Picard writes them) while `artist` keeps
the credit as it reads, so players can list "A × B" under both A and B.
`creditArtists(query)` adds those tags to albums filed before: from the
album's MusicBrainz release, or, for an album filed by its own tags, by
splitting the credit only where every part is an artist the library already
holds. Separators alone would split bands such as "Earth, Wind & Fire".

Album art can be corrected after import, since a wrong embedded picture is
otherwise fixed only from a shell on the server. `albumArt` reports the
pictures in each file and the cover images beside them. `removeAlbumArt`
strips embedded pictures, and `setAlbumArt` (or an upload on the Library page)
replaces them with one image, scaled as imports scale fetched art. Imports
embed art and write no cover file, so embedding is the default; a cover file
is written only when asked for, and the cover images it displaces go to the
bin, because players such as Navidrome show a folder image before embedded
art.

WAV, AIFF and ALAC albums filed before imports converted them can be converted
afterwards: `convertToFlac` (or "Convert to FLAC" on the Library page) makes
each a FLAC of the same samples and tags exactly as an import does, checked
before the original goes, and the album keeps its import date. Files FLAC
cannot hold exactly, floating point or a lossy codec in the container, stay.
It also encodes again a FLAC well past the size of its samples uncompressed,
which séanced 0.37.0 and earlier made of some 24-bit audio.
Each file's spectrum is read first, and a file that looks like a lossy source
converts only once approved (`approve: true`, or ticking the album after its
spectrograms in the preview): FLAC claims lossless, and the spectrum cannot
tell a lossy source from a master with a cutoff of its own. A preview reads
every track, seconds each, so the page works out at most 20 albums at a time.

`binDuplicates`, `binAlbums`, `refile`, `creditArtists`, `enrichLibrary`,
`reimportAlbums`, `removeAlbumArt`, `setAlbumArt` and `convertToFlac` take `preview: true`,
which returns what they would write and changes nothing, so a client can show
the change before making it. Applied, each runs in a task of its own that the
request only waits on: an assistant's call that times out, or a dropped
connection, does not stop a write part way through an album, and the outcome
is logged either way.

## The Library page

The Library page lists every album, newest import first, narrowed by a search
(beets' query terms), an import date (today, this week, this month, or since a
date, from local midnight), a format (an album's is its first track's, as
`format:=WAV` finds it) or what needs attention: albums held more than
once, and albums not where the current naming rules file them. Each row says
when it was imported and carries those marks, with the reason a copy is spare
and where the rules would put it. The list is not paged.

Opening an album shows its files with every tag sift reads, its cover, where
the rules file it, and what can be done to it. Re-tagging lists the releases
that fit the files, closest first, or takes a release id or link pasted from
MusicBrainz or Discogs, and retags the files in place: nothing is downloaded.
Editing takes album-wide fields and each file's disc, track, title and artist
by hand. Albums ticked in the list, or every album the filter finds, are
re-filed, credited, enriched, re-tagged against their closest release, or have
their spare copies binned together.

Every write previews first, album by album: each field a re-tag or edit
changes in each file, as it is and as it would be, and where the file moves
(for a re-tag, also whether the cover is replaced and where the album's other
files go); each file's move for a re-file; each file's artist credits and
whether they come from the MusicBrainz release or a split by artists the
library already holds; the genres and lyrics enriching would add; where each
spare would go in the bin. Gain is the exception, since measuring it means
decoding the audio; the preview says it is measured on apply. Each album can
be unticked in the preview, and applying applies what the preview showed and
nothing else. A preview works out at most 50 albums for the actions that ask
MusicBrainz or LRCLIB; local ones preview every album selected. The run goes
on in the background, an album at a time, with progress and a result for
each, and a restart resumes it.
