# Meeting personal notes

Status: accepted for [#287](https://github.com/harshanandak/sidenote/issues/287).
See the [design](https://github.com/harshanandak/sidenote/issues/287#issuecomment-7877529858)
and [lead acceptance](https://github.com/harshanandak/sidenote/issues/287#issuecomment-7877557722).

## Problem

After a meeting ends, the user needs to add notes or revise what they
captured live or imported, even if no summary exists. Opening a shortened
or empty view and saving it could silently erase part of that record.

## Decisions

- Each meeting has one editable document, the existing `notes.md`. No
  migration or separate copy is needed. Editing leaves generated summaries
  alone. Summary regeneration never writes personal notes.
- On a finished meeting's Notes tab, offer **Add notes** or **Edit notes**.
  Open the full document. Only **Save** commits changes. Confirm before
  clearing a nonempty note.
- When leaving with unsaved changes, offer **Discard** and **Keep editing**.
  Discard leaves the saved bytes intact. Keep editing retains the draft.
- Recording stays with the live editor. Merged meetings remain read-only
  until we verify that editing a combined view cannot overwrite a source
  recording. #508 owns standalone notes and annotations.

## Storage and save semantics

At `a6a23327`, `src/core/live.rs:328–339` bounds the read but strips a BOM,
decodes invalid UTF-8 with replacement and trims whitespace. The display
helper also turns errors into empty text. The editor needs a lossless read.

1. Bind the draft to the original meeting. Read up to `NOTES_MAX_BYTES`,
   rejecting oversized, unreadable or invalid UTF-8 files. Preserve the
   original bytes, including whitespace and line endings. Only a missing
   file in an existing meeting starts a new blank note. Track absence
   separately from a present zero-byte file.
2. On Save, hold `NOTES_WRITE_LOCK` through comparison and replacement
   (`src/core/live.rs:21–22,341–363`). Recheck deletion suppression and
   folder existence. Never recreate a deleted meeting. Reread the file
   and compare its presence and bytes with the original snapshot.
3. If the file appeared, disappeared or changed, refuse the stale save.
   Keep the draft available for comparison and let the user reload.
   Otherwise use `store_io::atomic_write` to replace the file with a
   flushed temporary file. A confirmed clear saves empty content.
4. On failure, report the error and keep the draft. Only after success
   update the saved snapshot, mark the draft clean and refresh meeting data.

The lock serializes cooperating writers in this process. An external sync
writer can still change the file between comparison and replacement.

## Search and Ask

Search already includes `Meeting.notes` as `SearchSource::Notes`
(`src/core/search.rs:92`). Search and Ask should label this source
**Your notes** within existing access boundaries. After a save, both
should find new text and stop matching terms removed from the note,
provided those terms occur nowhere else.

## Slices and acceptance

Keep each slice within 400 lines of production code.

1. **Design.** This document records the accepted decisions, failure
   handling and verification plan for #287.
2. **Core.** Add the guarded read and save in `src/core/live.rs`. CI covers
   absent, captured, imported and cleared notes, rejects invalid reads,
   and verifies stale, deleted and failed saves cannot overwrite data.
3. **Editor.** After #1528 frees `src/ui/meeting/reading.rs`, verify Add
   and Edit with and without a summary, clear confirmation, both dirty
   exit choices, draft retention on failure and refresh after Save.
   Merged views expose no edit action.
4. **Retrieval and preservation.** Verify attribution, replacement and
   removed terms in Search and Ask. Compare saved bytes across restart,
   upgrade fixtures and summary regeneration.

## Out of scope

Standalone notes and annotation links belong to #508. Changes to live
capture, merged-meeting editing and cross-process conflict resolution
are outside this plan.
