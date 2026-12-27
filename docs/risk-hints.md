# Risk hints

Risk hints / 潜在风险提示 mark the places in an analysis that deserve a second
look. After a turn ends, a separate expert, the **Risk Advisor**, reads what you
asked for and every step the turn took, and attaches a short note to the step,
script or reply it is about.

It only advises:

- The turn is not held back. The notes arrive after `Done`.
- Nothing is changed or rerun, and the agent is never asked to revise its work.
- A turn the advisor has nothing to say about shows nothing.

Risk hints replace the automatic review that used to run before a turn ended
and ask the agent for one correction. The Reviewer specialist is still there
for a review you ask for (`/review`).

## Turning it on

- **Per conversation:** the composer's agent menu → **Risk hints / 潜在风险提示**.
- **Default for new conversations:** Settings → Hooks → **Risk hints**.

The switch is the one the automatic review used, so a conversation that had
automatic review on now gets risk hints. It is off by default: each advised turn
is one more model call.

**Risk Advisor model / 风险提示模型** on the Hooks page opens the Risk Advisor
under Settings → Specialists, where you can bind it to a model. Unbound, it uses
the default model; in an ACP conversation it uses that conversation's ACP agent
as a separate read-only one-shot session.

## Asking for it yourself

You can run the Risk Advisor on a turn whether or not the switch is on:

- **Risk analysis / 风险分析**, the button next to **Review / 审查** under a
  reply, analyzes the turn that reply belongs to.
- The composer's **+** menu → **Risk analysis**, and the `/risk` command,
  analyze the latest turn.

This is also how to try again when the automatic pass failed. Analyzing a turn
again replaces its notes; if the new pass finds nothing, the old notes are
removed and the status line says so.

A turn that is still running cannot be analyzed, and neither can an earlier
turn that a compaction has moved out of the conversation's working context.

## What it looks at

The advisor is given one turn: your request, then each reply and each tool call
with the code or command that ran and its output. It is not given earlier
turns, and it cannot run tools or read files.

It goes through a fixed checklist, in this order:

1. **Request / 需求.** Whether the code does what you asked: a different test
   than the one requested, a sample you excluded that is still in, the wrong
   group, column, threshold or reference.
2. **Wording / 表述.** A number or conclusion in the reply that no output of the
   turn supports, or that goes further than the output does.
3. **Data / 数据.** Merges, joins and filters whose row or sample counts were not
   checked before and after; rows dropped silently; duplicated keys.
4. **Statistics / 统计.** No multiple-testing correction; a test that does not
   match the design; a comparison whose direction is easy to read backwards.
5. **Reproducibility / 可复现.** Reference or annotation versions that differ
   between steps, randomness without a seed, hard-coded absolute paths.

With the switch on, only turns that ran at least one tool and ended on an answer
are advised. A turn that stopped to ask you a question, was cancelled, or was cut
off is not. A turn you ask about yourself is analyzed as it is.

The advisor's report gets an output budget of at least 16,384 tokens, within
what the model accepts, even when the model profile's own limit is lower.

A reasoning model can still spend all of that on thinking and return nothing.
The advisor is then asked once more with less reasoning: thinking off for a
DeepSeek model, low effort for another model whose profile sets a higher one.
The first request keeps your settings, because a model that thinks gives better
notes. If the second request runs out too, the status line says to choose
another model or a lower reasoning effort. The Reviewer works the same way.

## Where the notes appear

- **On the step.** A note about a tool call is drawn on that step, under its
  header. The steps of a finished turn are folded into one summary row; that row
  shows how many notes are inside.
- **On the reply or the request.** A note about what the answer says is drawn
  under the answer; one about the request itself, under your message.
- **Under the turn.** A **Risk hints** card lists every note of the turn.
  **Go to step / 定位到步骤** opens the folded steps and scrolls to the one the
  note is about.

Each note has a category, a one-line title, what in the step raised it, and what
to check. The colour of its left edge is its severity; red is reserved for high.

Notes are kept with the conversation and are there when it is reopened. Rewinding
past a turn removes that turn's notes; a turn that is resumed and ends again
replaces them.

## Limits

- A note is placed by the tool step's position among the turn's tool steps and
  by the tool's name. If the transcript on screen does not line up with what the
  advisor read, the note stays in the card and no step is marked, rather than
  marking the wrong one.
- A turn whose request was compacted away while it was still running is not
  advised: steps are counted from the request.
- Notes are per turn. They do not follow a script into a later turn, a figure
  into a paper, or an archive, and nothing is remembered about a script that has
  not changed.
- The advisor sees tool output up to a size limit, and code up to a larger one.
  It reads what the turn recorded, not the files on disk.
- If the advisor's call fails, the status line says that the risk analysis did
  not run for the turn. The turn itself is unaffected; use **Risk analysis**
  under the reply to run it again.
- The Linux server host (`wisp-server`) does not run the Risk Advisor and does
  not show its notes.

## Checking it by hand

1. Turn on **Risk hints** in a conversation's agent menu.
2. Ask for an analysis with a clear requirement, for example a paired test on
   two columns with one sample excluded.
3. When the turn ends, the answer appears at once. A few seconds later the
   **Risk hints** card appears under the turn if the advisor found something.
4. Click **Go to step** on a note: the folded steps open on the marked step.
5. Reopen the conversation: the card and the marks are still there.
6. With the switch off, click **Risk analysis** under a reply: the status line
   shows that it is running, then the card appears or the status line says
   nothing was flagged.
