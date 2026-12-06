# Automatic database copies

[简体中文](upgrade-backups.zh-CN.md)

Wisp's database migrations only go forward. So that an upgrade which goes
wrong can be undone, Wisp keeps a copy of each database before a different
app version migrates it. The desktop also keeps a daily background copy of each database it
opens, and a project database that SQLite reports as damaged is restored
from the newest copy automatically.

## What is copied, and when

Each database records the app version that last migrated it. When another
version, newer or older, is about to open it, Wisp first copies it. Otherwise
the desktop copies already-open databases in a sequential background pass after
the main window loads, when the newest copy is older than 24 hours:

| Database | Copied when |
| --- | --- |
| `wisp.sqlite` (application database) | background maintenance after the main page loads |
| `library.sqlite` (global library) | the same background pass |
| a project's `.wisp/project.sqlite` | the next background pass after that project opens |

The first pass starts five seconds after the main page loads; subsequent passes
check once a minute and include projects opened since the previous pass. Backup
age comes from the UTC timestamp in its filename, independent of preserved file
modification times. Maintenance does not open unused project databases or hold
the project-pool registry lock during a copy. Pre-upgrade copies still finish
before migration. Headless store users can call `maintain_daily_backups` explicitly.

Copies are written to `backups/` in the application data directory, never into
a project folder:

- Windows: `%APPDATA%\science.wisp-science\wisp-science\backups\`
- macOS: `~/Library/Application Support/science.wisp-science/wisp-science/backups/`
- Linux: `~/.local/share/science.wisp-science/wisp-science/backups/`

A file is named `<database>.<UTC time>.pre-<version>.sqlite`, for example
`wisp.20261006-120301.pre-1.18.0.sqlite`: the state of `wisp.sqlite` just
before 1.18.0 opened it. The day's copy is named
`<database>.<UTC time>.daily.sqlite`. Project copies are named
`project-<project id>.…`; the id is the `project_id` in the project's
`.wisp/project.json`.

The three most recent copies of each kind are kept per database. Daily copies
of all databases together are also kept within 2 GiB: above that, the oldest
daily copies are deleted first, whichever database they belong to, but the
newest daily copy of every database always stays, and pre-upgrade copies are
neither counted nor deleted by this rule. The folder
can be deleted at any time to free disk space. A copy that cannot be written
(a full disk, a read-only folder) is logged and does not stop Wisp from
starting. A database that fails SQLite's `quick_check` is not copied, so a
damaged database never replaces the good copies it will be restored from.

Installing an older version is not a rollback by itself: the older version
opens the database as the newer one left it. It does take its own copy first,
so the newer state is kept too.

## A database a newer version changed is not opened

Every schema change Wisp makes is recorded by name in the database. Before
opening, migrating, copying or writing a database, Wisp reads those names
through a read-only connection. When the database holds a change this
version does not know, a newer version of Wisp changed its structure, and
this version refuses to open it instead of guessing:

- **A project** shows *This project was last opened by a newer version of
  Wisp. Update Wisp to open it; the project was left unchanged.*, with the
  newer version when it is known and the database's path. Other projects keep
  working.
- **The application database** (`wisp.sqlite`) stops the desktop at startup
  with *Your Wisp data was last opened by a newer version of Wisp…*. Wisp
  does not start over with an empty database. `wisp-server` and the
  `wisp-science` CLI print the same refusal and exit.
- **The library** (`library.sqlite`) shows the refusal where starred items
  are used.
- A synced project folder whose latest version another device published
  with a newer Wisp, and a project export made by one, are refused the same
  way when imported or pulled.

Nothing is written to a refused database: no migration, no copy in
`backups/`, no change to the recorded version, and no `-wal` or `-shm` file
beside it when there was none.

What to do: install the newest Wisp (see [App updates](app-updates.md)) and
open the project or data again. If you need to stay on this version, restore
the copy taken before the newer version opened it — the
`….pre-<newer version>.sqlite` file in `backups/` — by following
[Restoring a copy by hand](#restoring-a-copy-by-hand); everything the newer
version recorded since is lost.

The version number alone does not refuse a database. One last opened by a
newer release that changed nothing in its structure (a typical patch release)
opens as before, with the copy described above, so stepping back one release
keeps working. Wisp releases made before this check was added do not have it
and still open newer databases as described above.

## Code snapshots are kept for recent Runs only

Each Run records the command it ran, the git commit and any uncommitted patch
(up to 1 MB) in its project database, so the Run can be reproduced later.
Nothing removed those rows before, and one project's table reached 584 MB
(#1689). The same background pass now keeps the code snapshots of the newest
200 Runs of each project and of every Run that is still needed, and deletes the
rest, oldest Runs first, after the day's copy has been taken.

A Run's code snapshot is never deleted while:

- the Run has not ended (draft, submitted, running, paused or cancelling);
- the Run belongs to an exploration round that has not been promoted or
  abandoned, or whose promotion has not finished;
- a publication cites the Run as evidence or reproduces it.

The Run itself, its inputs and outputs, environment snapshot, logs and research
graph links are not touched; only the code snapshot rows go, and a publication
that later cites such a Run cannot mark it re-executable. Deleted rows free
space inside the database file for reuse; the file itself does not shrink.

## A damaged project database is restored by itself

When opening a project fails because SQLite reports its `.wisp/project.sqlite`
as damaged (`database disk image is malformed`, `file is not a database`),
typically after the app was force-quit or the disk lost power, Wisp:

1. renames the damaged file to `project.sqlite.corrupt-<UTC time>` in the
   same `.wisp` folder, together with any `-wal`, `-shm` or `-journal` file
   beside it, so nothing is lost for a manual salvage;
2. copies the newest copy from `backups/` that opens into its place, or, when
   no copy exists, creates an empty database that still lists the project;
3. records which of the two happened in the application database
   (`wisp.sqlite`), not in the project database it just replaced.

Conversations recorded after the restored copy was taken are not in the
database. Workspace files, `.wisp/artifacts/` and git history are never
touched. The damaged file is kept until you delete it.

### The recovery notice

The damage can be found by opening the project, but also by the project list,
project sync or other background work, which only write to `wisp.sqlite`.
Whichever found it, the next time you enter the project the desktop opens it
and shows a notice above the message box:

- **Restored from a backup copy** (amber): names the copy that was put back
  and when. Conversations and records made after that copy are missing.
- **Rebuilt empty: history not recovered** (red): no copy opened, so the
  project now has an empty database. Its conversations, Runs and other records
  are no longer listed; they may still be salvageable from the damaged file.

Both show where the damaged file was kept and, when known, the `backups/`
folder, and link to this page. The notice stays, also across restarts, until
you close it with its close button; once closed it does not come back. A
project that was damaged more than once shows one notice per recovery.
Opening a project shows the notice instead of failing once with the old
"open the project again" error.

## Restoring a copy by hand

If project export reports **Source database verification failed**, keep the
database and its journal files together and use the recovery steps below.
For **Export package verification failed**, keep the source project and retry
the export. See [Project transfer](project-transfer.md) for the checks Wisp runs.

Restoring discards everything recorded after the copy was taken. Nothing below
deletes a file, so the step can be undone by moving the files back.

1. Quit Wisp completely.
2. In the application data directory, move `wisp.sqlite` to another folder,
   together with `wisp.sqlite-wal` and `wisp.sqlite-shm` if they exist. Leaving
   those two beside a restored database can corrupt it.
3. Copy the chosen file from `backups/` into the application data directory and
   name it `wisp.sqlite`.
4. Start the Wisp version you intend to keep using.

For a project database, do the same in the project's `.wisp` folder with
`project.sqlite` and any `project.sqlite-journal`, `-wal` or `-shm` beside it.

Projects created after the copy was taken are no longer listed once
`wisp.sqlite` is restored. Those that keep their own `.wisp/project.sqlite` are
untouched and can be added again with **Import project → Import project
folder**.

Projects kept in a cloud folder with snapshots ([project sync](project-sync.md))
keep their live database under `project-cache/` rather than in the project
folder. It is copied the same way, but putting a copy back by hand is not
supported yet; open an issue instead of replacing files there.

If sessions are missing but nothing was upgraded in between, see the
[project-database recovery steps](project-database-recovery.zh-CN.md) first;
a copy does not help when the data is intact but attached to another project.
