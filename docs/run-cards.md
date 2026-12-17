# Conversation Run cards

Runs launched by `run_in_context` (or `wisp_run_in_context`) and file transfers
launched by `transfer_between_contexts` stay visible in the conversation while
submitted, running, or cancelling. Once a Run succeeds, fails, is cancelled,
times out, or is lost, its card moves inside its submission tool row in the
**Processed / 已处理** activity group. Tool rows are collapsed by default. Expand
the group and the submission row to inspect the Run status, command, output,
environment, and available result-review actions.

Cards are linked by the exact Run ID in the tool result, including both
background submission results and `wait_for_completion` results. Multiple Runs
keep separate cards. An explicit `monitor_run` does not leave a duplicate card
outside the group after completion. Folding does not stop or delete a Run, and
folded cards remain accessible when reopening the conversation.

Runs without a matching submission in the loaded transcript retain the existing
standalone monitor behavior, including dismissal for completed cards. Historical
full Run results can restore their cards even when absent from the recent Runs
list; submission-only results still need their Run in that list.

A card reads its full Run record (command, output tails, environment) only when
it is shown and the Run list reports something the record it holds does not
have: a new status, end time, exit code, progress, poll error, harvest or
cleanup state, or different output. A card restored from a full Run result in
the transcript already holds that record, so it is drawn from it and read again
only if the list disagrees. A card that draws nothing (dismissed, or folded into
its submission row) reads nothing. A failed read is still retried after five
seconds.

## What a job is started with

On this computer outside Windows, in WSL and over SSH, the job's script sets
`PYTHONPATH`, `R_PROFILE_USER` and `WISP_RUN_REPORT_DIR` before your command, so
that the Python and R it starts write down their version and packages. What you
had set stays in effect. [Publication evidence](publication-evidence.md) says
what is recorded and when it is not.

### 作业启动时带了什么

在本机（Windows 除外）、WSL 和 SSH 上，作业脚本会在你的命令之前设置
`PYTHONPATH`、`R_PROFILE_USER` 和 `WISP_RUN_REPORT_DIR`，让作业启动的 Python 和 R
记下自己的版本和包。你原有的设置继续生效。记录了什么、什么情况下记不到，见
[Publication evidence](publication-evidence.md)。

## Move a Run to the background

While a turn waits on a Run (`monitor_run`, or `run_in_context` with
`wait_for_completion`), the conversation is busy until the Run ends. The bell
button on an active Run card, **Move to background / 转到后台**, ends that wait
without touching the Run: the agent gets `wait_backgrounded` and is told not to
monitor the Run again, finishes its reply, and the conversation takes new
messages while the Run keeps executing. The card stays live and notes that it
is running in the background. The button also works on a card no turn is
waiting on; it then only asks for the completion message.

When the Run succeeds, fails, is cancelled, times out, or is lost, Wisp appends
one message to the conversation that started it, with the Run title, outcome,
exit code, elapsed time, Run ID, and execution context, and raises a desktop
notification unless that conversation is showing in a foreground window. A
turn running in that conversation at that moment finishes first. The message
is part of the conversation history, so a later question about the result
reaches an agent that knows the Run ended. The agent is not resumed on its own.

The request is stored with the Run, so a Run that ends while Wisp is closed is
reported after the next launch. Cluster jobs submitted through
`scheduler_job.sh --follow` (Slurm `sbatch`, PBS, LSF, Grid Engine) are Runs
that last as long as the job, so they report the same way. Only Runs started
from a conversation can move to the background, and there is no way to bring a
backgrounded Run back into a waiting turn; ask the agent about it instead.

## Runs tab in the right pane

Long sessions bury Run cards in the transcript. The right pane's **Runs / 运行**
tab (add it with **Add panel**, or from the View menu and command palette) lists
the active conversation's Runs and file transfers without scrolling: working
Runs (submitted, running, cancelling, paused) sit at the top, newest first, and
the tab label carries their count as a badge. Finished Runs collapse into a
**Completed** group below. The tab reuses the conversation Run card in embedded
mode, so cancel, result review, and the output preview behave the same, but
there is no dismiss action and transcript dismissals never hide a row here. Only
work that produces a Run record appears: `run_in_context` Runs and
`transfer_between_contexts` transfers. The synchronous `shell` tool and agent
workflows do not; workflows stay on the **Agents** tab.

## Preflight budget

A `run_in_context` preflight runs the interpreter/package handshake with a
budget that scales with the language and the declared packages: R gets 15 s
plus 10 s per package (capped at 120 s) because every package is attached, and
Python gets 10 s plus 2 s per package (capped at 60 s) because only import specs
are resolved. A handshake that times out is retried once with twice the budget,
so a cold Bioconductor library on a fresh session is not reported as a broken
interpreter. The agent can set `preflight.timeout_secs` (1–600) explicitly when
a package is known to start slowly; a second timeout fails the `interpreter`
check with a message that names both budgets. Syntax parsing has its own fixed
15 s budget.

## When another conversation already ran it

Before `run_in_context` submits a Run, it compares it with the project's newest
200 Runs that succeeded or are still running in **other** conversations. Repeats
inside one conversation are never questioned, and a Run that took under a minute
and registered no outputs is ignored.

| Match | What happens |
| --- | --- |
| **Repeat**: same command, same execution context, and nothing it names is known to have changed | Nothing is submitted. The agent gets `already_run` (conversation, time, outputs), tells you, and asks whether to use those results. It submits with `rerun: true` when you choose a new Run. |
| **Similar**: the same command after a script or input changed or on another server, or a different command that shares at least half of its data files and a specific tool (STAR, DESeq2) | The Run is submitted and the agent gets `similar_runs` to mention. With `wait_for_completion`, the call returns at once so that you can still cancel. |

Declared `input_paths` are compared by checksum. The project scripts a command
runs are kept with the Run (text files up to 256 KB, eight per Run, none that
seem to hold a credential) and compared by content. Any other local file counts
as changed when it was written after the earlier Run ended. Files that exist only
on a server are not checked; the reminder lists them in `not_checked`. A Run whose
registered outputs are all gone is not offered.

The reminder covers Runs only, not the `shell` tool or the Python and R runtimes.
It does not recognise the same analysis done with another tool, or scripts called
by other scripts. The similar match is a guess from names, so it never blocks.
ACP agents get the same reminder from `wisp_run_in_context`.

### 其他对话已经跑过时

提交 Run 之前，Wisp 会和同一项目**其他对话**中最近 200 个已成功或仍在运行的 Run
比较。命令、执行环境相同，且没有发现涉及的文件有变化时，先不提交：Agent 会说明是
哪个对话、什么时候跑的、结果在哪里，并询问是直接使用还是重跑。脚本或输入有变化、
换了服务器，或者另写了脚本但数据文件和专用工具大致相同时，照常提交，只附带一句提醒。
同一对话内的重跑不提醒；不到一分钟且没有登记产出的 Run 不提醒；已登记的产出全部
丢失的 Run 也不提醒。只存在于服务器上的文件无法核对，提醒中会列出。`shell` 工具和
Python/R 运行时中的计算不在范围内。

## Shell exit status on Windows

The synchronous `shell` tool runs its command inside a PowerShell script block
and reports the native tool's `$LASTEXITCODE` when one ran. Windows PowerShell
5.1 otherwise exits 1 whenever native stderr is merged into the pipeline
(`Rscript … 2>&1 | Tee-Object run.log`), because the stderr lines become error
records even though the tool succeeded. When no native command ran, a failing
cmdlet still yields exit 1, and an explicit `exit N` is passed through. A cmdlet
failure that follows a successful native command in the same script is still
masked by that native exit code; end such scripts with an explicit `exit`.

Local output harvest honors `bundle: true`: matching files (including files
inside selected directories) become one deterministic tar.gz artifact, with one
logical output key. Repeating a harvest for unchanged contents reuses the same
artifact version. Local bundling uses Rust tar/gzip and needs no external `tar`
program on Windows or macOS. File and total copy limits apply to the archive.

本地产出收取支持 `bundle: true`，将匹配文件及所选目录中的文件打包为单个
tar.gz 产物。内容不变时重复收取不会新增版本；复制预算按压缩后的归档大小计算。
`write` 工具会在项目内创建缺失的父目录，并在创建前校验现有祖先路径及符号链接。

The `write` tool creates missing parent directories within the project after validating existing ancestors and symlinks.
