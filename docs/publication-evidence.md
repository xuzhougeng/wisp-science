# Publication Evidence Workspace

The Publication Workspace selects the small set of project evidence that
supports a manuscript. It is separate from project backup and Session export.

Open **Publication** (**论文整理** in the Chinese interface) from the project
sidebar. It opens a dedicated project page
and keeps the project sidebar available. Returning to a conversation or project
files restores the ordinary workspace. Escape dismisses an open binding form,
waiver dialog, title being renamed, pending removal, or outline editor, one
layer at a time; it does not close the project page itself.

The page has four sections: **Figures & tables** (**图表**), **Evidence**
(**来源明细**), **Finalization check** (**定稿归档**), and **Version history**
(**版本记录**). It opens on Figures & tables. Evidence pairs the manuscript outline with the selected
results, their analysis lineage, and the recorded purpose / selection rationale.
Exact IDs and verification metadata remain available under **Version and
verification details**. Version history opens the actual stored revision;
creating a new revision retains the historical evidence of its parent.

The page uses the available project-pane width on large displays. The manuscript
outline stays compact while evidence expands into two or three columns on wider
panes. New-paper guidance and its form sit side by side when space permits;
editing forms retain a readable width. Layout breakpoints follow the pane width,
so resizing the sidebar or using a narrower window returns the page to stacked
layouts without changing evidence order or selection.

## Putting the paper's figures together

Work in conversations as usual; nothing has to be registered along the way.
When the paper is due, name it on the Publication page and fill it from what the
project already made.

**Results not in the paper yet** lists the figures and tables that the
project's conversations and runs wrote, newest first, with the conversation or
run that made each. One figure saved as PNG and PDF is one row. The images a
reply showed are included; the data a project started from, files in hidden
folders, files that are gone from the project folder, and results made inside an
exploration that was not merged are not. At most 200 results are listed. **Add to
paper** puts a result into the draft as a new figure or table with the next free
number, as supplementary material, or into an item chosen beside the button.

Each figure and table is a card with its thumbnail, files, the conversation or
run behind it, and one status:

| Status | Meaning |
| --- | --- |
| Source complete | The code, inputs and environment behind this exact content are on record |
| Source likely | The source was matched by path and time, or its environment was not recorded |
| Source not recorded | No conversation code or run is known to have written the file |
| Made again since. Update | The project's file differs from the one in the paper; a click takes the new content |
| May need redoing. Input changed: … | The file is unchanged, but a script or data file it was made from has other content now |
| Copy kept, project file gone | The file left the project folder; the paper still has its own copy |
| No file yet | The item has no selected file |

A card shows its image, the first page of a PDF, or the first rows of a CSV or
TSV table; other files show their type. Click it to open the file large, at the
content the paper keeps, with zoom, the code that made it, and the left and right
arrows to go through the paper's images. A listed result opens the same way
before it is added, at the content the project file has now, and the Evidence tab
opens each file of an item that has several. TIFF is shown as PNG and keeps its
own format in the paper; EPS cannot be shown. The line with the conversation or
run leads to the sources. Cards can be renamed, moved, and removed. Two
numbered titles trade their numbers when one is moved, and later numbers close up
when one is removed ("Figure 2B" is a panel and keeps its title). Removing a card
never deletes a project file.

An assistant can do the same in a conversation: ask it to put the paper's
figures together, and `paper_evidence` with the `candidates` action shows it the
same list.

### Talking about the figures with the AI assistant

**AI assistant** (**AI 助手**) at the top of the page opens a conversation beside
it, so you can ask about what you are looking at: which of several figures is
clearest, what should be fixed before submission, which results belong in the
supplement. It is an ordinary conversation of the project with its usual model,
approvals and history, and is listed with the others once it has a message. The
project keeps one for its paper; **New conversation** starts over.

- With every message the assistant is told which version the page shows and its
  figures and tables, so “this figure” needs no path. It opens images and tables
  itself. Judging pictures needs a model that can see images, or a vision model
  in Settings; a figure kept only as PDF, SVG or TIFF has to be rendered first.
- The speech-bubble button on a card or a listed result attaches that file to
  the next message. Attach several to compare them.
- It is told to recommend first and to change the paper only for what you asked
  for or agreed to. It can add, replace, rename, reorder and take out figures
  and tables with `paper_evidence`; the page updates by itself. It never needs to
  delete a project file for this. A finalized version cannot be changed.
- **Continue in the full window** leaves the page with the same conversation.
  Closing the page returns to the conversation it was opened from. In a narrow
  window the conversation is below the paper. Whether it is open is remembered.

External ACP agents do not have `paper_evidence`: they can look and recommend,
but not change the paper or check a derivation.

### How a file is traced to a conversation

Wisp keeps the SHA-256 of each file that a conversation's code, command or file
tool writes beside the execution record: figures and tables, and as well what
lies between two steps, such as an `.rds` or `.h5ad` object or a script. Files
are only read for this, never copied. The limits are 64 MiB for a file, and 100
files and 1 GiB for a call, figures and tables first. A file beyond them has no
checksum, is traced by path and time, and never counts as verified.

A call may read a file and write it again under the same path, as is common for
`.h5ad`. When its code or a script it runs shows this, Wisp also keeps the
SHA-256 of what the file held **before** the call, within the same limits. A file
that the call writes first and then reads back is its own, and no input.

A file in the paper is then traced, in this order:

1. to the Run that registered it;
2. to the execution that left exactly this content;
3. to the last execution that wrote the path before the file was registered, if
   that execution's output was not kept. This is never shown as exact.

Executions from before this was recorded have no checksums, so their figures are
at most "likely". An execution known to have left other content is never named.
The inputs shown are the files that the code, or a script it ran, read, by path,
and for the Python session also the files it opened (see What the Python
session opens).

A saved `.py` or `.R` file that the assistant ran in the Python or R session is
kept as the code of that step, as it was when it ran, and counts as one of its
inputs. Files it opens are found the same way as for `Rscript plot.R`.

The environment is what the Python or R session that ran the code reports about
itself: its version and platform, with the installed packages for Python and the
loaded ones for R. This holds for any interpreter the session uses, in WSL or
your own installation as well. **A command is different:** Wisp does not know
which interpreter `Rscript plot.R` or `python plot.py` started, so its
environment counts as not recorded, and its figure is at most "likely". To have
it on record, have the script run in the Python or R session.

**A Run has the Python and R it starts report themselves.** The settings of the
context and of the host that a Run is launched with do not count: the Python or
R version among them, from checking the context or from the Run's own preflight,
is that of the context's default interpreter, which need not be the one the
command started, and the packages are not listed. So the job's script puts a
startup file in front of every Python and R that the command starts, on this
computer, in WSL and over SSH:

- `PYTHONPATH` begins with a folder of the Run that holds a `sitecustomize.py`.
  What you set before stays after it, and a `sitecustomize` of your own still
  runs. Each Python writes its version, platform and installed packages once.
- `R_PROFILE_USER` names a profile of the Run. It first reads the profile R
  would have read (the one you named, else `.Rprofile` in the working folder,
  else the one in your home folder) and writes the version, platform and loaded
  packages when the session ends.
- `WISP_RUN_REPORT_DIR` names the folder the reports go to, in the Run's own
  folder. Nothing of the environment variables is written into a report.

When the Run ends, whether it succeeded or not, Wisp reads the reports back and
keeps them with the Run. Its environment then counts as recorded, and a
derivation through it can close, when every language the Run started left a
report. A Run whose command or scripts name both Python and R needs both.

An interpreter that cannot be reached leaves nothing, and the environment then
counts as not recorded, as before. A report that is missing shows as a gap; one
taken from another interpreter than the one that ran would not. This holds for:

- `Rscript --vanilla` or `--no-init-file`, and `python -I`, `-E` or `-S`;
- a container that does not pass the environment or the Run's folder on;
- a PBS or SGE job submitted without `-V`, and a compute node that does not see
  the Run's folder;
- Python before 3.8;
- a Run on Windows outside WSL, which is started from PowerShell;
- a Run from before this was kept;
- more than 16 different interpreters, or reports of more than 128 KiB together.

A language counts once for a Run. When one `Rscript` of the job left a report
and another was started with `--vanilla`, the Run counts as recorded with what
the first one loaded; Wisp cannot tell that a second one ran.

The reports name Python and R only. An aligner or another program the command
starts is not in them, in a Run as little as in a session whose code calls one,
so note its version yourself where it matters. After a project is exported and
imported, a Run's environment is not carried along and counts as not recorded.

Figures that R, a command or a Run made, some of which earlier versions showed
as "Source complete", are "likely" until they are made again. Nothing they kept
was changed or lost.

**What the Python session opens.** The paths in a call's code do not tell
everything it read: the path may be a variable that an earlier call set, come
from a configuration file, or be one of many in a folder the code goes through.
The Python session on this computer and in WSL therefore reports, with each
call, the project files it opened for reading, whatever the code calls them.
Wisp counts them as inputs of the call beside the ones the code names, keeps
their SHA-256 like that of any other input, and a derivation follows them.

- A file counts when Python's own `open` reads it, which is how `pandas`,
  `json`, `csv`, `pickle`, `numpy.load` and most readers get at a file, and when
  `h5py` opens it for reading, which covers `.h5ad`, `.h5` and `.loom`.
- A reader that opens files in compiled code of its own is not seen: Arrow and
  Parquet, `pysam`, `polars`, a database driver. Such a file still counts when
  its path is in the code, as before.
- Only files that were in the project before the call and that it left
  unchanged are taken from the report. A file the call also wrote is followed
  by what its code says, as described above.
- The interpreter's own files, and a virtual environment inside the project
  folder, are the environment and not inputs. A Python module of the project
  that the code imports is an input.
- A call that opens more than 512 project files reports none of them, and
  counts by its code alone.
- A file that a program started by the code reads, and any file outside the
  project, is not reported. Neither is anything by the R session, or by a
  session on another computer over SSH.

A report only adds inputs. A call that reported nothing is not known to have
read nothing.

**What a call takes from the session's memory.** Loading a large object once
and drawing many figures from it leaves the figures' calls without a file they
read. The Python session therefore says, with each call, which names the code
read without binding them itself, and for each of them the earlier call that
bound it and every later call that had the object in hand: a call such as
`sc.pp.normalize_total(adata)` binds nothing and changes everything, and one
that only looked cannot be told from it. Modules and what is imported from them
are left out. A function, class or object written in the session reads the
session's names when it is used, so a call that uses one also takes the names
its code reads, as they are bound at that time; one kept inside a list or a
dictionary is not followed. Wisp keeps this with the call, and also keeps a call that wrote
no file when it bound or used such a name, with the files its code names and
their content. A derivation follows these links from the call that drew the
figure to the calls behind the object and on to the files they read (see How a
figure was derived). A session on another computer over SSH does not report
this.

**In the R session** the same is read from the code of each call, because R
gives no way to watch it:

- A call takes every name of the session that its code names and does not bind
  first. A name is bound for certain by `name <- value` as a statement of its
  own, or when it is new after the call.
- Who may have changed it since depends on what it holds. A vector of numbers
  or text, a factor, a date or a function changes only by an assignment, so
  only calls that assign to it are listed: `x[2] <- 0`, `names(x) <- ...`, or
  `x <- ...` inside `if`, `for` or a function. A list, a data frame or an object
  such as a Seurat one is listed with **every** call that names it, as in
  Python.
- An environment, an R6 object, a data.table or a pointer is changed for all
  its names at once. A name bound by a call that had one in hand counts as
  another name for it, so `dt2 <- dt` followed by `dt2[, x := 1]` is a change of
  `dt`.
- `source("helpers.R")` with the path written out is read as if the file stood
  in its place, up to 16 files of 512 KB, four deep. A function reads its names
  when it is called, as in Python.
- A column that is named like a variable of the session, as `group` in
  `aes(x = group)`, counts as that variable. A name in quotes counts where it
  names a function, and in `save()`, `as.name()` and `sym()`.

Some code can bind or read a name without spelling it out: `assign`, `get`,
`eval`, `parse`, `<<-`, `load`, `attach`, `environment()`, `setwd`, and a
`source` whose path is put together or that says where to evaluate. A call with
any of these counts as having had every name in hand, and what it took is marked
as not fully known, which a derivation shows as a gap. So does every later call
that uses a function such a call defined. The same mark, without the first part,
is set when a call goes on from what an earlier one drew: `ggsave()` without a
plot of its own, `dev.copy()`, or a file device an earlier call left open.

Not seen in R: an environment inside a list within a list or in a slot of an
object, and anything a package changes through compiled code. The R session
does not report the files it opens; those are still read from its code.

### When a figure may need redoing

A call that writes a file also keeps the SHA-256 of the project files it read
(with the same limits, counted apart), and a Run is bound to the exact content of its
declared inputs. A draft compares these with the project folder. When one has
other content, the card says **May need redoing** (**可能需要重做**) and names
it; hover for the full list. `paper_evidence` tells the assistant the same, and
the export lists it among what to check, because the source data it copies is
then not what the figure was drawn from. A file that the same call read and wrote
again is left out, since the call itself changed it, and the export does not copy
it as source data.

Wisp only knows that the content changed, not whether the change matters: a
script that gained a section for another figure counts too. Running the code
again settles it, also when the figure comes out identical. Putting the input
back does as well. An input that was deleted is not reported.

This covers what is on record, so no notice is not a promise that a figure is up
to date:

- A file counts as read when its project path appears in the command or code, or
  when an R, Python or shell script that the command or code ran opens it. Wisp
  finds the latter by reading the script, not by watching it run, so it sees a
  path that is written out or put together from constants, such as
  `file.path("data", "counts.csv")` or `DATA / "counts.csv"`. It does not see one
  that depends on an argument, a loop, a configuration file or a listing of a
  folder. R Markdown, notebooks and other languages are not looked into.
- Code in the Python session is the exception: the session reports the files it
  opens, so those count however their path came about (see What the Python
  session opens).
- Scripts started with `source()` or from a shell script are followed, up to 16
  for one call and 512 KB each. An imported Python module of the project counts
  as an input itself, but not what it opens.
- A path in a branch of the script that did not run counts too. One that the
  script only writes, prints or has in a comment does not.
- Attachments count like other project files when they are read in the project's
  `uploads/` folder (up to 5,000 entries). Attaching a newer copy of a file
  keeps it under a new name beside the old one, which is therefore not a change:
  have the figure made from the new copy. Code that writes to `uploads/` is not
  recorded as having made the file.
- Only direct inputs are compared. Data behind an intermediate table counts once
  that table is made again.
- Files over 64 MiB that conversation code read, files outside the project, and
  conversation figures made before this was recorded are not compared.

### How a figure was derived, and what is missing

Each figure and table card of a draft shows a derivation level with the number
of gaps; click it for the steps, the starting points and each gap. Wisp checks a
figure against the project's records by itself when it is added to the paper and
when it takes a new file, so a level is there without asking. That check states
nothing: a figure nobody described is graded from the records alone.

Ask the assistant how a figure or table came about ("how was Figure 2 made, and
what is missing?") to have the steps described and the starting data declared.
It calls `paper_evidence` with the `derive` action, and what it states is kept
with the figure and stands in every later check.

**Check again** (**重新核查**), in the unfolded derivation, checks the figure
against the records as they are now, with the time of the last check beside it.
Use it after a step was run again or a starting file was restored: the level on
the card is that of the last check and does not move by itself for those.

**What the project's scripts suggest.** Beside a gap the card may show a line
marked **Inferred** (**推断**):

- for a file that nothing on record made, the one script of the project that
  writes it, with the line and the files it read before;
- for a step that ran a script whose inputs are not on record, the files that
  script opens.

This is read from the Python and R scripts under `scripts/` and
`analysis/scripts/` as they are now, the same way the Relationships view of the
[Research journey](research-journey.md) reads them, with the same limits. It is
no record: nobody knows that the script ran, or ran as it reads now. A hint
never changes a level or the number of gaps. It says where to look. A file that
a script writes is no starting data, so do not have it declared as such; have
the step that makes it run on record instead. The assistant is given the same
hints when it checks a derivation, and is told to read the script before it
states anything from them. There is no hint when two scripts write the same
file, when the script writes no file at all, or when the project has more or
larger scripts than are read.

**Relationships** (**关系图**) in the unfolded derivation opens the Research
journey on the figure's file: what made it, what that was made from, and what
uses it, including what was only inferred. When that view has no record of the
file, it searches for the file's name instead. There the file carries the level
of its last check, in the index and on the record, and **See the derivation in
Publication** (**在论文整理中查看推导**) leads back to its card with the
derivation unfolded. The Relationships view never checks a derivation itself.

The rule is borrowed from proof assistants such as Lean, without using one: the
assistant that states a derivation does not grade it. It says what each step
does and where the starting data came from. Wisp follows the project's records
back from the paper's file (the code that wrote it, the files that code read,
the code that wrote those) and decides from them alone whether a step holds. A
step nothing backs is listed as a gap, the way an unfinished proof lists what is
left to show.

| Level | Meaning |
| --- | --- |
| Not derived | Nothing on record made the file and no step was stated |
| Stated, not verified | Steps are stated or matched by path and time, but the step that made the paper's file is not verified by its content |
| Last step verified | The code that made exactly this content is on record; the chain behind it has gaps |
| Chain closed | Every step back to the declared starting points holds on record |

A step is **verified** when the record names the code and holds the checksum of
what it left, **by path and time** when what it left was not kept, and **stated
only** when the assistant describes it and nothing on record made the file.
Where the next step's record holds what it read, the two are compared: a file
that was changed between being written and being read is a gap at that file.

Where a step read a file and wrote it again, the chain goes on to the step that
left what the file held before. The same path is then listed once for each step
that wrote it. When nothing on record wrote it before, the content it had then is
the starting data. What the assistant says of such a file is taken to be about
the step that wrote it last; only "reads no data" can be said of an earlier one.

A chain ends at its starting points, which the derivation rests on without
explaining them: data the assistant declares as having entered the project from
outside (with where it came from), the scripts a step ran, and external
resources a run registered. A starting file is held at the content the step
that read it is recorded to have read. Where no record holds that, as for a file
only the assistant says a step read, it is held at the content it had when it
was declared, up to 64 MiB, and a later check notices that it changed.

A step that reads no data, such as a diagram drawn by its code, simulated values
or a data set that ships with a package, can be a starting point as well. The
assistant has to declare it and say where the content comes from. The card lists
it under **Starts from** as "declared to read no data" (**声明：无输入数据**) with
that sentence: Wisp cannot verify it, so check it as you would the origin of a
data file. The declaration holds for the execution it was made about. Once the
file is made again it has to be declared again, and it counts for nothing when
the record names a data file the step read.

Gaps found on record:

| Gap | Meaning |
| --- | --- |
| Nothing on record made it | The paper's file has no recorded code and no stated step |
| Changed after the recorded code wrote it | Code wrote this path but left other content than the paper has, or than the next step read: the file was edited afterwards |
| The step is only stated | The assistant describes the step; no record backs it |
| Its content was not kept | The record was matched by path and time alone, because the file is over the limits or the record is older than its checksums, or a Run registered the output by its address without a checksum. Also when a step rewrote the file and what it held before was not kept |
| Read by a step, origin unknown | An input no code made and nobody declared as starting data |
| What the step that made it read is not on record | Conversation code made the file and its record names no input at all: its code names no project file, and the session reported opening none. The data may have been in the memory of the session, outside the project or online, or, in an older record, in the same file before the step rewrote it. A script that was written down is not reported, as it holds no data |
| Taken from the session's memory, and its calls are not all on record | The step used an object that the Python or R session held, and a call that made it or had it in hand left no record: it ran before Wisp kept this, the session was started before, or more than 32 calls had the object in hand. In R also: the step or a call behind it could bind or read names without spelling them out, or went on from an earlier call's drawing |
| What this script read is not on record | The step ran a script and no data file it opens is on record: an older record, or paths Wisp could not read from the script |
| Said to be read, but the code does not name it | Neither the step's code nor its scripts mention the file |
| The code was not kept / the environment was not recorded | The step's record is incomplete. The environment of a command is never recorded, and that of a Run only when the Python and R it started could report themselves (see How a file is traced to a conversation) |
| Changed since it was declared / no longer in the project | A starting file differs from, or is missing since, its declaration |

What the assistant itself could not confirm, such as a threshold or sample size
that appears in the figure but not in the code, is listed separately as **To
confirm** and never changes the level.

**What you confirm.** A level says how far the records carry a figure back. It
cannot say that the starting data is what the assistant says it is, or that a
point the assistant raised has been looked into. Those are yours: in the
unfolded derivation of a draft, each starting point under **Starts from** and
each point under **To confirm** has a **Confirm** (**确认**) button. Once
confirmed it shows when, with **Take back** (**撤回**) beside it, and the card
counts them next to the level, as in **2 of 3 confirmed** (**已确认 2/3**).

- Only you confirm, on this page. A check never does, and neither does the
  assistant: `paper_evidence` tells it which points are confirmed and has no way
  to mark one. It is told to say which are not confirmed yet.
- A confirmation never changes the level, and a level never needs one.
- A starting point stays confirmed through later checks while it is the same
  file, with the same content and the same statement of where it came from.
  When the assistant declares it with other words, or takes the content the
  file has now, that is another claim and is not confirmed.
- A point the assistant raised stays confirmed, and stays listed, even when the
  assistant later raises other points in its place. Take the confirmation back
  to let it go.
- A finalized version shows what was confirmed when it was finalized, and
  **Not confirmed** (**未确认**) for the rest. Nothing can be confirmed there.

A confirmation holds no note of what you checked or decided: write that into
the conversation or the manuscript.

**When the steps ran in another environment.** A check also puts the
environments of the chain's steps side by side, as their interpreters reported
them: a Python or R session after each call, the Python and R that a Run
started when they ended. When two steps ran with another version of Python or
R, on another platform, or with another version of a package both name, the
card says **Environment changed** (**环境有变化**) beside the level. Unfolded,
it lists the environments with the steps that ran in each, and what differs:
the interpreter and the platform first, then the packages the steps' code
names, then the others, up to 30. The values are in the order of the
environments above them.

This is no gap and never changes a level: every step can hold on record while
the table was fitted with one version of a package and the figure drawn with
another. Whether that matters is yours to judge, and a methods section should
name the versions each step really ran with. `paper_evidence` tells the
assistant the same. To have one environment throughout, run the earlier steps
again in the later one; the next check then says nothing.

What is compared is what was reported, so no notice is not a promise:

- A package only one of two steps names does not count. R names the packages
  that were loaded, so a later call of a session names more, and a package
  installed between two steps was not there for the first to use.
- A step whose environment is not on record (see the gap above) is not
  compared, nor is a command, a program that Python or R started, or the
  system libraries behind a package.
- Python and R are each compared with themselves only.
- Whether the environment a step ran in still exists is not checked: Wisp never
  asks an environment from outside what it holds.
- A derivation checked before this was kept says nothing until it is checked
  again.

A derivation belongs to the item and is checked for the files it has. When the
figure is made again and updated in the paper, it is checked again for the new
file by itself. What the assistant said of a step stays with the file that step
made: files it said were read are compared with the new code, and a step said to
read no data has to be declared again, because that held for one execution only.
If such a check cannot be done, the card says the check was for earlier files,
and **Check again** tells why. A new version of the paper starts with its
figures' derivations. A finalized version keeps them in its manifest and is
never checked again: a figure that had no derivation when the version was
finalized shows "Derivation not checked" there.

A level is the one of the last check. A chain through a Run that an earlier
version of Wisp called closed keeps that level until it is checked again; then
it is "last step verified", with the environment as a gap. The same goes for a
chain with a step whose inputs are not on record.

To close a chain at such a step:

- When its code names what it read, for example a file outside the project, the
  assistant states that file and you say where it came from.
- When it used data an earlier call had loaded, and the gap says the calls
  behind the object are not all on record, have the result made again in a Python
  session started for it, or in one call that reads the data from its file.
  Nothing said about the old calls can close the chain. In a session whose
  calls are all on record the chain goes through the object by itself.
- When it is an older record of a step that rewrote the file it read, run that
  step again from the original file.
- When it reads no data at all, the assistant declares that, as above.

A starting file that changed after a recorded step read it does not change the
derivation of the figure the paper has; the card's own status says that the
figure may need redoing.

Limits: an intermediate file over 64 MiB, which many `.h5ad` files are, has no
checksum, so a chain through it cannot close. Neither can one through an `.rds`,
`.h5ad` or other file that is no figure or table and was written before Wisp kept
checksums of those: run the steps again to have them on record.

A chain goes through an object in the memory of a Python or R session: the step that
drew the figure names the objects it took, and each call that made such an
object or had it in hand since is a step of its own, marked as in the session's
memory, with the files it read. This is what the session reported, so it holds
for calls made since Wisp kept it. Every call that had the object in hand is
listed, because one that changed it in place cannot be told from one that only
looked: a session in which the object was drawn many times has many such steps,
and a file one of them read counts as an input. A copy under another name is
followed as the same object; a part of it kept under another name, such as
`obs = adata.obs`, is not, so a change made through the part is missed. A step
of this kind that reads no file, such as a threshold set in code, is not asked
for inputs: its code is on record. A file it opened under a path its code does
not spell out counts when the session reported opening it (see What the Python
session opens), and is not seen otherwise.

For a session over SSH, and calls from before this was kept (an R session
before 1.30), data taken from memory is still not seen as an input. That is reported as a gap only
when the step has no input on record at all. **Such a step that also read
another data file can still count as closed**, for example one that joins a
table in memory with `groups.csv`. The same holds for a step that read a file and wrote it again **before Wisp
kept what such a file held**: its record does not name the file as an input, so
run those steps again from the original file. Code that only adds to a file, such
as `to_csv(mode="a")`, or that hands it to a function Wisp does not know, does not
read it as far as Wisp can tell, so what was there before is not followed. When
two steps read different contents of one path, only the one the chain comes to
first is followed, except for what a file held before a step rewrote it. What a
script opened is on record only where Wisp could read it from the script (see How
a file is traced to a conversation); the rest is what the assistant states,
checked against the script's text. A chain is followed for at most 40 steps.
Rerunning the chain in a clean workspace is not part of the level; see Precise
evidence and clean verification below.

### Exporting for submission

**Export for submission** asks for a folder and writes a new one inside it, for a
draft as well as a finalized version. It never overwrites an earlier export.

```text
<Paper> - <Version>/
  Figures/         Figure 1.png, Figure 1.pdf
  Tables/          Table 1.csv
  Supplementary/   Figure S1.png, Table S1.xlsx
  Source data/     tables bound to a figure, and data files the code read
  Code/            the code behind each figure and table
  Sources.csv      every file with its code, inputs, and checksum
  README.txt
```

Files in Figures, Tables and Supplementary are the paper's own copies, checked
against the checksum they were added with; a newer file in the project does not
replace them. Data and script files the code read are copied as they are in the
project at export, which `README.txt` states. Inputs over 50 MiB, and ones that
are missing or outside the project, are named in `Sources.csv` instead. The page
then lists what to check: items without a file, files whose content is no longer
available, files without a known source, inputs that changed since, inputs left
out, and code that may hold a password or key (it is exported, so check it
before sharing).

The export is a working folder. The Capsule below is the locked, verifiable
archive and stays optional.

## Items and evidence

A Publication contains ordered
manuscript items (Section, Claim, Figure, Table, Methods, and Supplement) and
one or more revisions. Draft revisions can be edited. Frozen and Published
revisions are read-only; use **Clone revision** to continue work without
changing historical evidence.

Besides the Figures & tables section, evidence is attached to any item of the
outline in one of two ways:

- ask the assistant in a conversation to set a file as evidence for the paper
  (for example "set `figures/fig1.png` as Figure 1 and
  `figures/fig1_source.csv` as its source data"). The assistant calls the
  `paper_evidence` tool, which registers the project file as a result at the
  content it has now and binds that exact version to the named figure, table
  or section of the paper's draft revision. A paper or an item whose title is
  new is created; with one paper in the project the paper need not be named.
  Setting the same file again after it changed replaces the older version on
  that item and keeps its reason. The tool also takes a registered Artifact
  or a Run by id, lists every paper with its items and evidence, and removes
  one binding. It works on files inside the project folder, in the project's
  own conversations (not in an exploration), and only on a draft revision; or
- choose **Use in publication** on a registered Artifact tile, on a persisted
  Run card, or in the toolbar of an enlarged image, PDF or table, including one
  opened from a reply.

**Use in publication** opens the Publication page with the binding form directly
under the page tabs, in place of the evidence list. **Cancel** or Escape closes
only the form and returns to Evidence. A file starts a new figure or table
unless another item is chosen. Without a paper the result stays selected while
one is created on the same page. The form records:

- the exact target revision and manuscript item;
- an optional purpose and, under **More options**, the supported Claim;
- Candidate, Selected, or Rejected selection state;
- Public, Restricted, or Private visibility.

An Artifact selection is resolved to its current exact `ArtifactVersion` when
the binding is saved. The binding never follows `Artifact.latest_version_id`
afterward. The evidence panel shows the exact source ID, review and
reproduction state, lineage quality, version/checksum details, drift, and
revision-local supersession.

## Freezing

**Finalization check** separates inspection from locking. **Check this revision**
prepares exact evidence and runs dependency and safety checks, then returns the
revision to Draft even when the checks pass. The check may capture snapshots;
it does not commit a frozen manifest. **Confirm and lock evidence** becomes
available after a successful check and reruns all checks before committing.
Evidence or policy changes invalidate the displayed check. Both commands validate
that the revision belongs to the active mainline project.

Select the intended Capsule visibility (Private by default) and explicitly confirm PHI /
PII and redistribution review where applicable. The readiness panel reports
blockers, warnings, omissions, documented waivers, and the resulting capability
level:

- `archived`
- `traceable`
- `re_executable`
- `reproduced`

A Figure or Table needs a source: a Run, or code recorded in a conversation. One
made in a conversation is reported as the warning `produced_in_conversation`
because Wisp cannot rerun it automatically; its code, inputs by path, and
whether the content matched are kept in the manifest under `executions`. One
with neither is the blocker `producing_run_missing`.

Historical live files without trustworthy creation-time checksums are captured
as a new `late_capture` version and reported as
`historical_content_unverified`. They are not rewritten to look like original
Run output.

Public policy never includes Restricted or Private dependency bytes. Those
dependencies remain manifest references or omissions with access instructions.
Frozen evidence and its manifest hash are retained independently of ordinary
Artifact, Session, undo, and garbage-collection operations.

## Building a Capsule

Frozen and Published revisions expose **Build Capsule**. The save produces a
deterministic ZIP derived only from the stored frozen manifest and exact
content-addressed snapshots. It never falls back to a current workspace file.
Every copied blob is streamed through SHA-256 verification before the archive
is published.

The schema-v1 archive contains:

- `capsule.json`, `checksums.sha256`, `README.md`, `REPRODUCE.md`, and
  `CITATION.cff`;
- the exact frozen manifest and selected evidence under `evidence/`;
- Run, input, output, code, and environment lineage under `provenance/`;
- access instructions and reference-only dependencies under `data/`;
- immutable reference results and the verification report.

Entry names, ordering, timestamps, and permissions are normalized. Rebuilding
the same revision from the same immutable blobs produces the same archive
bytes and SHA-256. Public Capsules copy only Public allowlisted bytes;
Restricted and Private dependencies remain metadata and access instructions.
Traversal paths, symlinks, credential-like content, missing snapshots, and
checksum mismatches fail closed. Each attempt is recorded separately from the
frozen revision, including its revision-manifest hash and archive hash.

## Precise evidence and clean verification

Besides Artifact versions and Runs, a binding can anchor an exact
`MessageSpan`, `ToolCall`, `ExecutionLog`, `CodeCell`, or `ExternalResource`
identity. The Publication page no longer has a dialog for typing these
identifiers; such bindings are displayed, checked, and frozen like any other.
Message and tool locators contain the frame, persisted message
sequence, and UTF-8 byte range or tool-call ID. Execution and code anchors use
the exact execution-log ID, never the most recent execution for a path. Wisp
copies the selected text, arguments, result, code, log, or resource metadata
into a hash-authenticated binding snapshot when it is bound. Later Session
compaction or deletion cannot change that snapshot.

A Frozen or Published evidence card with a producing Run exposes **Verify in
clean workspace**. Verification:

- creates a new temporary directory;
- copies only exact input and code snapshots allowed by the frozen manifest;
- clears the inherited process environment and restores a small
  platform-required allowlist;
- rejects non-local contexts, unsafe paths, credential-like commands, and
  commands with explicit network access;
- records the actual context capabilities, host OS/architecture, locale, and
  timezone fingerprint;
- compares every declared output against the frozen reference; and
- stores an append-only reproduction run and per-output report without
  changing the Frozen Revision.

The backend supports byte-exact SHA-256, normalized UTF-8 text, semantic JSON,
and numeric absolute/relative-tolerance comparators. The Workspace action uses
SHA-256 by default and shows environment parity, comparator, output path, and
pass/fail status.

`reproduced` is an effective display capability, not a mutation of the frozen
manifest. Wisp shows it only when every Run named by that manifest has a
completed report with parity for every captured environment field, exit code
zero, and all required comparisons passing. A failed or mismatched rerun
remains `re_executable`.

## Current scope and limitations

Clean verification currently supports local Runs only. Its fresh directory,
allowlist, cleared environment, path checks, and process cleanup prevent
accidental access to ordinary project files, but this is process-level
isolation rather than a hardened OS/container network sandbox. Do not use it
to execute untrusted code. Commands that obtain network access indirectly
through an interpreter or spawned child are outside this release's threat
model.

Structured text, JSON, and numeric comparisons are limited to 16 MiB; SHA-256
comparison streams files of any supported size. The advanced precise-evidence
dialog requires persisted IDs and byte offsets. The ordinary conversation picker
supports passage selection; direct selection from the chat transcript and visual
code-cell selection remain follow-up interaction improvements.
Interpreter, package, container, CUDA, and driver versions participate in
parity only when the selected Execution Context captured them in its
capabilities. A `reproduced` report therefore means the declared outputs were
reproduced under the recorded fingerprint; it is not proof that an
uncaptured dependency was identical.

Wisp does not currently expose destructive garbage collection for
content-addressed Artifact blobs. Frozen source records are protected from
ordinary deletion; any future blob collector must treat Frozen and Published
manifests as retention roots.

Until a clean rerun satisfies the full contract, the product calls the result
a Publication Evidence / Traceability Capsule rather than claiming full
reproducibility.

## Manual smoke check

1. Open **Publication**, create a Draft revision and Methods/Figure item, then
   choose **Use in publication** on a persisted Run card with exact inputs,
   outputs, code, and environment, and bind it.
2. In a conversation have code draw a figure as PNG and PDF, then open
   **Publication**. Confirm one row for it under **Results not in the paper yet**
   and choose **Add to paper**. Click the card and the listed images: each opens
   large with its code, and one Escape returns to the page. Draw it again and
   confirm the card offers the update. Rename it, press Escape immediately, and
   confirm only the rename closes. Choose **Export for submission** and compare the folder with
   `Sources.csv`.
   Open **AI assistant**, attach two results with their speech-bubble buttons and
   ask which is clearer. Ask it to add one, and confirm the card appears without
   a refresh. Close the page and confirm the earlier conversation is back.
   Confirm the added card shows a derivation level and a count without asking,
   and that clicking it lists the steps, the starting points and the gaps. Ask
   the assistant how the figure was made and what is missing, and confirm its
   description appears on the steps. Draw the figure again, update it, and
   confirm the derivation stays unfolded, is about the new file and keeps the
   description. Choose **Check again** and confirm the time beside it changes.
   Choose **Confirm** on a starting point and confirm the card counts it, the
   level stays, and **Check again** keeps it. Ask the assistant to declare the
   same file with another origin and confirm the point is no longer confirmed.
3. Confirm the draft's Evidence section shows the hint. From a registered Artifact tile choose **Use in publication** and
   press Escape immediately; only the binding form should close and the
   project page should remain on Evidence. Choose it again and bind it.
4. In **Finalization check**, choose Private or Restricted, check the revision,
   and confirm it remains Draft. Change a policy option and confirm the lock
   action becomes unavailable until another check. Then confirm and lock.
5. On the frozen Run evidence card, choose **Verify in clean workspace**.
6. Confirm the report lists environment parity and one result per output. A
   changed output or environment must leave the capability at
   `re_executable`.
7. Open **Version history**, clone a revision, and navigate back to the original.
   Confirm the original evidence remains read-only. Return to a conversation via
   the sidebar and confirm the normal workspace is restored.
