# How a request becomes an album

From a search to a tagged album in the library, and what happens when a step
fails. The GraphQL operations named here are what the web UI's buttons call.

## The steps

1. `grab(query)` searches for a few seconds, groups results into folders per
   user (disc folders such as `CD 1` count as their album), keeps those whose
   path mentions every word of the query as often as the query does, puts
   live, demo and remix folders behind the album unless asked for, and ranks
   lossless first (FLAC before WAV), then a free upload slot, queue length and
   speed.
2. The best folder's full listing is requested from the peer and each file is
   queued. Each peer is asked for at most three jobs, a hundred files and a
   gigabyte at once (`PEER_MAX_*`); further jobs for it wait here, so queueing
   a whole discography from one sharer does not run into the per-user queue
   limits most sharers set. A peer that still refuses files for a full queue
   ("Too many files", "Too many megabytes") is asked for them again once what
   it accepted has arrived, less often each time, and only left after six
   hours (`peer_queue_full`). Other failed files are asked for again from the
   same peer twice, resuming from what arrived; after that, or after twenty
   minutes without a byte, the next of four fallback folders is tried. With
   none left, the album is searched for again: by the title the job was given,
   the tags of what arrived, or the artist and album its folder sits under,
   never by a scans or disc folder's own name ("Covers", "CD2"), and a copy
   found is taken only when its folder names the same album. A folder already
   being fetched, or imported in the last day, is not fetched again. Cruft
   such as `.nfo`, `.sfv` and cover scans (`OPTIONAL_EXTENSIONS`) is asked for
   first but never waited on: sharers often list a file they will not send,
   and once the music has arrived whatever of it is still queued is dropped.
   A person can also untick files to skip on a downloading job, or mark it
   complete to import what has arrived (`skipJobFiles`, `finishDownload`).
3. Every lossless-labelled track is checked for a lossy or upsampled source
   (see [the transcode check](#the-transcode-check)). An album where a quarter
   of the tracks confidently fail is held as `suspect` with per-track
   spectrograms, for a person or assistant to import anyway or replace.
   WAV, AIFF and ALAC files are then converted to FLAC: the same samples, at
   about half a WAV's size, with the tags and art carried across (a WAV's ID3v2 chunk,
   with its RIFF INFO filling what that lacks). libFLAC, the reference encoder, is
   built into the binary. Each FLAC is decoded again and
   checked against the MD5 of the samples it was made from before the
   original is removed. ALAC is converted because a player streaming it can
   seek only once it has the MP4's index, which is often at the end of the
   file. Only integer PCM and ALAC are converted: a WAV carrying a lossy
   codec (μ-law, A-law, ADPCM), or an `.m4a` holding AAC, is never made a FLAC. A decoded MP3 saved as
   PCM is integer PCM too, so an album is held as `suspect` on even one file
   it would convert that the check reads as a lossy source, where otherwise
   it takes a quarter of the tracks; a master with its own cutoff reads the
   same, so approving it after looking at the spectrograms, or naming its
   release, converts and imports it. A conversion stopped part way (a
   restart) is finished or undone before the next attempt reads the folder,
   so it never sees a half-written FLAC or both copies of a track. A file
   FLAC cannot hold exactly (floating point, more than 24 bits, ALAC
   in surround) is kept as it came; if any other does not convert, they all
   are.
4. When every file has arrived, sift matches the folder against MusicBrainz.
   A complete match below the distance threshold is tagged, given cover art
   and moved into the library by the configured template. Anything less
   certain stops in `review` with candidates for a person or an assistant to
   choose from. A release the matcher did not find can be named by pasting its
   MusicBrainz ID or URL. For a release MusicBrainz lacks, the files can be
   imported as they are by their own tags when those describe one album
   (`importAsIs`); a single file with no album tag, as a store's single comes,
   is filed as its own album named by its title. A job in review keeps its
   files, so they can be put right and matched again rather than fetched
   anew: `editJobTracks` corrects tags that lead the matcher to the wrong
   tracks (a bonus disc ripped on its own and numbered as disc 1), and
   `skipJobFiles` deletes files that do not belong (a folder holding the
   album twice).

While MusicBrainz is refusing requests, and Discogs is off or has nothing for
the album, the job waits (`waiting`) and tries again after 30 seconds, a
minute, two minutes, then every five, each give or take a fifth so jobs put
off together come back apart. After 24 tries it fails for a person to retry. A
waiting job can be cancelled, or filed by its tags (`importAsIs`) or a named
release (`resolveJob`) without waiting the outage out.

When Discogs has releases for the album but none close enough to apply, the
job waits too, carrying those releases as its candidates: its card lists them
to pick from at once. After four tries without MusicBrainz it goes to `review`
with them rather than waiting longer.

An import's card on the Downloads page says what it is doing and for how
long: checking the audio and converting to FLAC (each with the bytes done),
searching MusicBrainz, comparing candidates, a wait on MusicBrainz with its reason, fingerprinting,
Discogs, cover art, writing tags and moving into the library, with the
MusicBrainz requests it has made and the budget the service last reported.
GraphQL gives the same on `Job` (`stage`, `stageSince`, `stageUntil`,
`musicbrainzRequests`). Albums are filed one at a time: one waiting behind
another is `importing` too, but its card says "queued to file" and its `stage`
is null.

A filed album is in the library at once, and ReplayGain, genres, lyrics and
artist credits are added to it afterwards. The shares are then scanned so
peers can find it. A scan walks everything shared, so those that imports ask
for are at least ten minutes apart: an album imported on its own is shared
straight away, and one from a busy queue within about ten minutes, along with
the others filed meanwhile. Rescan shares on the Settings page, or
`rescanShares`, does not wait.

## Discogs

MusicBrainz is thin on some catalogues, small-label electronic music above
all, where Discogs often has the exact pressing. With `DISCOGS_TOKEN` set to a
Discogs personal access token, sift searches Discogs beside MusicBrainz for
every import and the two compete on distance: a close Discogs release is
applied without review, and otherwise its releases are offered beside
MusicBrainz's, each linked to its site. MusicBrainz wins a near tie, since its
releases carry recording and artist ids. When MusicBrainz is unavailable, the
import goes ahead on a close Discogs release rather than waiting on it, even for
files that name their MusicBrainz release, and offers the weaker ones while it waits, so an outage on one service does
not hold up an album the other knows; the job's log and event say when this
happened. The token
alone turns this on: the service adds beets' `discogs` plugin itself, since
nobody setting a token means it to go unused.

Discogs releases carry the id `discogs:<number>`, and a job in review, a
library re-tag, `resolveJob`, `compareRelease` and `reimportAlbums` take that
or a link to the release page. A link to a master release is taken as whichever
of its first 20 pressings is closest to the files, provided it fits them as
closely as an import would accept; otherwise the closest is named, to paste
instead. Comparing them takes about 20 seconds, and a pressing that cannot be
compared stops it rather than leave the choice to the rest. The Settings page and the `tagger` query say
whether Discogs is on. Without a token, a pasted Discogs release is refused.

## AcoustID

Some downloads arrive untagged or tagged too loosely for any release to match
strongly. With `ACOUSTID_CLIENT` set to an AcoustID application key
(registered at acoustid.org/new-application), sift fingerprints such a
folder's audio, looks the recordings up on AcoustID, and scores the releases
they appear on with what the audio says. As with Discogs, the key alone turns
this on.

## From a URL

An album bought elsewhere, such as on Bandcamp, arrives as a download link
rather than a peer's folder. `importUrl(url)`, or the link field on the
Downloads page, fetches it over HTTP into the same place a download lands,
unpacks it if it is a zip (one folder wrapping everything is unwrapped, and an
entry naming a path outside the archive refuses it), and continues from step
3. The tags are checked and chosen in the same review as any other album, so
a purchase is not filed until it matches or a person has looked at it, with
one exception: a purchase's tags come from its seller and are usually right,
so when MusicBrainz is still unavailable on the third try, a purchase whose
tags describe one album and carry a date is filed by them as `importAsIs`
would, and its import log and event say so. There is no other copy to fall
back to, so a failed fetch is retried from the same link. Only the link's host
is logged or shown, since purchase links carry access tokens, and a fetch is
capped at 8 GiB.

## The wishlist

A wish is a search kept running for something nobody has shared yet. The
service searches one wish per interval the server sets, least recently
searched first, which is the pace the server expects of a wishlist. With grab
on (`addWish(query, grab: true)`, or the toggle on the Wishlist page), the
first relevant folder found becomes a job as `grab` would make it; without
it, the wish only searches and records what it found.

## The transcode check

A lossy encoder low-passes its input, so a FLAC made from an MP3 has a
spectrum that stops dead below 20.5 kHz where a CD master runs to 21–22 kHz. A
gradual roll-off is read as a dark master, not a codec, and never holds an
album. A hi-res file is judged by whether anything at all sits above 26 kHz:
real recordings carry at least tape or microphone noise there, and a file
resampled up from 44.1 or 48 kHz carries none. A 24-bit file using only 16
bits is padded.

Measured on tracks from several albums (quiet, noisy and lo-fi material among
them) transcoded and decoded back to FLAC: no original was flagged; MP3 at CBR
128–320 kbps and `-V2`, padded 24-bit and upsampled 96 kHz files were caught
on every track. MP3 `-V0` from LAME 4 and AAC at 256 kbps keep the full band
and are not detected
([#8](https://github.com/radiosilence/seanced/issues/8)).

`seanced analyse FILE…` prints the check's reading of any files, one JSON line
each.

## When something goes wrong

Every outcome other than a clean import is recorded with a cause from a fixed
set (`stalled_peer`, `peer_queue_full`, `corrupt_copy`, `no_audio`,
`no_candidates`, `weak_match`, `incomplete`, `lossy_source`, `upsampled`, …)
and the version that produced it, in a history kept after the job itself is
gone. The Triage page and the `triage` query group them by cause with
examples, and `slsk_job_outcomes_total` counts them for a dashboard. A cause
that recurs is a fix to make in code; the version then identifies the jobs to
repair. Each job's page (`/jobs/<id>`) lists that history beside its source
and the other copies found, and stays readable after the job is removed, so a
failed or suspect job can be judged without the logs.

Some peers list an album and send something else. Marking such a job as a
scam (`markScam`, or Scam on its card) bans the peer, deletes what every job
holding or fetching its files downloaded, and fetches each of those albums
again from another peer, trying the job's fallbacks before a fresh search.
Doing all of that at once matters because a scammer usually lists many
albums, and its other jobs are as bad as the one noticed. A banned peer is
never taken as a source by `grab`, a fallback, `nextSource` or the wishlist,
and its folders are left out of search results, including answers reused
from a search made before the ban.
