"""What the R worker says a call takes from its session's memory.

The worker needs `jsonlite` for its protocol, which a plain R does not have.
These tests need base R only: a driver defines the worker's functions from its
file, leaves out its start (the check for jsonlite, the ready frame, the
request loop), and runs cells through the worker's own `execute_cell`.
"""

import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

RSCRIPT = shutil.which("Rscript")
WORKER = Path(__file__).resolve().parent.parent / "r" / "kernel_worker.R"

# One line per cell, its fields separated by tabs: the number of the call,
# whether its report is complete, the names it bound, the names it used
# (`name=1+2`, with `!` behind one whose calls are not all known), its error.
DRIVER = r"""
driver <- new.env()
driver$arguments <- commandArgs(trailingOnly = TRUE)
driver$run <- function() {
  lines <- readLines(driver$arguments[[2L]], warn = FALSE)
  cells <- split(lines, cumsum(lines == "#----"))
  number <- function(call) sub("^.*:", "", call)
  for (cell in cells) {
    result <- execute_cell(paste(cell[cell != "#----"], collapse = "\n"))
    session <- result$session
    uses <- vapply(session$uses, function(use) {
      paste0(
        use$name, "=", paste(number(use$calls), collapse = "+"),
        if (isTRUE(use$complete)) "" else "!"
      )
    }, character(1))
    cat(
      if (is.null(session)) "-" else number(session$call),
      if (is.null(session)) "-" else if (isTRUE(session$complete)) "complete" else "incomplete",
      paste(session$sets, collapse = ","),
      paste(uses, collapse = ","),
      if (is.null(result$error)) "" else strsplit(result$error, "\n", fixed = TRUE)[[1L]][[1L]],
      sep = "\t"
    )
    cat("\n")
  }
}
for (statement in parse(file = driver$arguments[[1L]], keep.source = FALSE)) {
  if (is.call(statement) && identical(statement[[1L]], quote(`<-`))) {
    eval(statement, envir = globalenv())
  }
}
driver$run()
"""


@unittest.skipUnless(RSCRIPT, "Rscript is not installed")
class RSessionNamesTests(unittest.TestCase):
    def _run(self, cells, files=None):
        """Runs the cells in one session. Each comes back as
        (call, complete, sets, uses, error), `uses` a dict of name -> calls,
        with `!` behind the calls of a name that are not all known."""
        with tempfile.TemporaryDirectory() as tmp:
            for name, text in (files or {}).items():
                Path(tmp, name).write_text(text, encoding="utf-8")
            Path(tmp, "driver.R").write_text(DRIVER, encoding="utf-8")
            Path(tmp, "cells.txt").write_text("\n#----\n".join(cells) + "\n", encoding="utf-8")
            done = subprocess.run(
                [RSCRIPT, "--vanilla", "driver.R", str(WORKER), "cells.txt"],
                cwd=tmp,
                capture_output=True,
                text=True,
                timeout=120,
            )
        self.assertEqual(done.returncode, 0, done.stderr)
        reports = []
        for line in done.stdout.splitlines():
            fields = line.split("\t")
            if len(fields) != 5 or not (fields[0] == "-" or fields[0].isdigit()):
                continue
            call, complete, sets, uses, error = fields
            taken = {}
            for use in filter(None, uses.split(",")):
                name, _, calls = use.partition("=")
                taken[name] = calls
            reports.append(
                (call, complete == "complete", sets.split(",") if sets else [], taken, error)
            )
        self.assertEqual(len(reports), len(cells), done.stdout + done.stderr)
        return reports

    def test_a_call_names_what_it_takes_and_who_made_or_had_it(self):
        reports = self._run(
            [
                "obj <- list(a = 1:3); outdir <- 'figures'; genes <- c('A', 'B')",
                # Binds nothing new and changes the object.
                "obj$a <- obj$a * 2",
                # Only looks: listed for the object, which it might have
                # changed, and not for the plain vectors.
                "n <- length(obj$a); paste(outdir, genes)",
                # Bound again from itself: reads the old one, starts anew.
                "obj <- lapply(obj, rev)",
                "length(obj)",
                "paste(outdir, genes)",
            ]
        )
        self.assertEqual(reports[0], ("1", True, ["genes", "obj", "outdir"], {}, ""))
        self.assertEqual(reports[1][2:4], ([], {"obj": "1"}))
        self.assertEqual(reports[2][2:4], (["n"], {"genes": "1", "obj": "1+2", "outdir": "1"}))
        self.assertEqual(reports[3][2:4], (["obj"], {"obj": "1+2+3"}))
        self.assertEqual(reports[4][3], {"obj": "4"})
        self.assertEqual(reports[5][3], {"genes": "1", "outdir": "1"})
        self.assertTrue(all(report[1] for report in reports))

    def test_only_an_assignment_changes_a_plain_vector(self):
        reports = self._run(
            [
                "genes <- c('A', 'B'); i <- 9L; when <- as.Date('2026-01-01')",
                "genes[2] <- 'C'",
                "if (TRUE) genes <- toupper(genes)",
                "for (i in 1:2) invisible(i)",
                "names(genes) <- c('x', 'y')",
                "paste(genes, i, format(when))",
            ]
        )
        self.assertEqual(reports[5][3], {"genes": "1+2+3+5", "i": "1+4", "when": "1"})
        # The loop reads its own variable, and none of the session.
        self.assertEqual(reports[3][3], {})

    def test_a_cell_takes_only_what_it_does_not_bind_first(self):
        reports = self._run(
            [
                "x <- 1; s <- 'old'; tmp <- 2; samples <- c('a', 'b'); c <- 5",
                "x <- 5; print(x)",
                "x <- x + 1",
                "r <- lapply(samples, function(s) toupper(s))",
                "g <- function(d, k = tmp) { tmp <- d * k; tmp + x }",
                # `c` is called, and the session's `c` is no function.
                "c(1, 2); t <- 3; mean(c(t, 1))",
                # A column of a table is no variable.
                "frame <- data.frame(x = 1); frame$tmp",
                "x <- stop('boom'); y <- 1",
                "print(x)",
            ]
        )
        self.assertEqual(reports[1][3], {})
        self.assertEqual(reports[2][3], {"x": "2"})
        self.assertEqual(reports[3][2:4], (["r"], {"samples": "1"}))
        self.assertEqual(reports[4][2:4], (["g"], {"tmp": "1", "x": "3"}))
        self.assertEqual(reports[5][2:4], (["t"], {}))
        self.assertEqual(reports[6][2:4], (["frame"], {}))
        # A statement that failed bound nothing, and nothing after it ran:
        # `x` is still the one of the third call.
        self.assertEqual(reports[7][2], [])
        self.assertIn("boom", reports[7][4])
        self.assertEqual(reports[8][3], {"x": "3"})

    def test_a_function_of_the_session_reads_its_names_when_it_is_called(self):
        reports = self._run(
            [
                "table <- c(1, 2, 3)",
                "total <- function() sum(table) * factor_k; factor_k <- 2",
                "table <- c(10, 20)",
                "total()",
                "factor_k <- 3; total()",
            ]
        )
        self.assertEqual(reports[1][2:4], (["factor_k", "total"], {"table": "1"}))
        # The table of the call before, and not the one it was written with.
        self.assertEqual(reports[3][3], {"factor_k": "2", "table": "3", "total": "2"})
        self.assertEqual(reports[4][3], {"table": "3", "total": "2"})

    def test_a_sourced_file_stands_where_the_call_does(self):
        files = {
            "helpers.R": "scale_up <- function(x) x * factor_k\nfactor_k <- 2\n",
            "broken.R": "this is ( no R\n",
        }
        reports = self._run(
            [
                "x <- 3",
                "source('helpers.R')",
                "y <- scale_up(x)",
                "factor_k <- 10",
                "scale_up(x)",
                # A file that cannot be read as code may have done anything.
                "try(source('broken.R'), silent = TRUE)",
                "source(paste0('help', 'ers.R'))",
                "scale_up(x)",
            ],
            files,
        )
        self.assertEqual(reports[1][1:4], (True, ["factor_k", "scale_up"], {}))
        self.assertEqual(reports[2][3], {"factor_k": "2", "scale_up": "2", "x": "1"})
        self.assertEqual(reports[4][3], {"factor_k": "4", "scale_up": "2", "x": "1"})
        self.assertFalse(reports[5][1])
        self.assertFalse(reports[6][1])
        # What they may have bound again is named with them.
        self.assertEqual(reports[7][3]["factor_k"], "4+6+7")

    def test_code_that_can_bind_or_read_unseen_is_said_to_have_had_everything(self):
        reports = self._run(
            [
                "obj <- list(1); n <- 1",
                "assign(paste0('dyn', 1), 5)",
                "length(obj) + n + dyn1",
                "counter <- 0; bump <- function() counter <<- counter + 1",
                # Calling it is as unseen as writing it.
                "bump()",
                "n + counter",
                "value <- base::get('n')",
            ]
        )
        self.assertEqual(reports[1][1:3], (False, ["dyn1"]))
        self.assertEqual(reports[2][1], True)
        self.assertEqual(reports[2][3], {"dyn1": "2", "n": "1+2", "obj": "1+2"})
        self.assertEqual(reports[3][1], False)
        self.assertEqual(reports[4][1], False)
        self.assertEqual(reports[4][3], {"bump": "4", "counter": "4"})
        self.assertEqual(reports[5][3], {"counter": "4+5", "n": "1+2+4+5"})
        self.assertEqual(reports[6][1], False)

    def test_what_is_shared_by_reference_is_followed_under_its_other_names(self):
        reports = self._run(
            [
                "store <- new.env(); store$x <- 1; plain <- list(x = 1)",
                # Another name for the same environment, and a copy of a list.
                "other <- store; copied <- plain",
                "other$x <- 2; copied$x <- 2",
                "store$x + plain$x",
                "store$y <- 1",
                "other$y",
                "kept <- list(inner = store)",
                "kept$inner$z <- 3",
                "store$z",
            ]
        )
        # The third call changed the environment through its other name. The
        # list it changed was its own copy.
        self.assertEqual(reports[3][3], {"plain": "1+2", "store": "1+2+3"})
        # `other` was bound from `store`, so reading it reads `store`.
        self.assertEqual(reports[5][3], {"other": "2+3+4+5", "store": "1+2+3+4+5"})
        self.assertEqual(reports[8][3], {"store": "1+2+3+4+5+6+7+8"})

    def test_drawing_that_goes_on_from_an_earlier_call_is_incomplete(self):
        reports = self._run(
            [
                "p <- 1",
                "ggsave <- function(...) invisible(NULL); last_plot <- function() NULL",
                # Without a plot of its own it saves the last one shown.
                "ggsave('a.png')",
                "ggsave('a.png', p)",
                "ggsave(filename = 'a.png', plot = p)",
                "pdf(tempfile(fileext = '.pdf')); plot(1)",
                # The device of the call before is still open.
                "lines(1:2); invisible(dev.off())",
                "p + 1",
            ]
        )
        self.assertEqual(
            [report[1] for report in reports],
            [True, True, False, True, True, True, False, True],
        )

    def test_names_given_as_text_count_where_they_name_a_variable(self):
        reports = self._run(
            [
                "genes <- c('A'); pick <- function(x) x; counts <- 1",
                # A label is no variable; a function called by its name is.
                "paste('genes', 'counts'); sapply(1:2, 'pick')",
                "save(list = 'genes', file = tempfile())",
            ]
        )
        self.assertEqual(reports[1][3], {"pick": "1"})
        self.assertEqual(reports[2][3], {"genes": "1"})

    def test_a_sourced_script_keeps_its_variables_from_the_worker(self):
        # `source()` writes to the global environment, where the worker's
        # request loop used to keep `result`, `code`, `frame` and `line`.
        files = {"setup.R": "result <- 42\ncode <- 'mine'\nframe <- 7\nline <- 1\n"}
        reports = self._run(
            [
                "source('setup.R')",
                "stopifnot(identical(result, 42), identical(code, 'mine'))",
                "stopifnot(identical(frame, 7), identical(line, 1))",
            ],
            files,
        )
        self.assertEqual(reports[0][2], ["code", "frame", "line", "result"])
        self.assertEqual(reports[1][3:], ({"code": "1", "result": "1"}, ""))
        self.assertEqual(reports[2][3:], ({"frame": "1", "line": "1"}, ""))

    def test_the_request_loop_keeps_nothing_in_the_global_environment(self):
        text = WORKER.read_text(encoding="utf-8")
        serve = text.index("serve_requests <- function() {")
        # Everything from the loop on is inside the function or calls it.
        tail = text[text.index("\n}\n", serve) + 3 :]
        statements = [
            line for line in tail.splitlines() if line.strip() and not line.startswith("#")
        ]
        self.assertEqual(
            statements,
            [
                "session_state$worker <- ls(globalenv(), all.names = TRUE)",
                "serve_requests()",
            ],
        )
        self.assertNotIn("\nrepeat {", text)

    def test_many_names_and_calls_are_cut_and_said_to_be(self):
        many = "; ".join(f"v{i} <- {i}" for i in range(70))
        reads = " + ".join(f"v{i}" for i in range(70))
        cells = [many, reads, "obj <- list(1)"] + ["length(obj)"] * 34
        reports = self._run(cells)
        self.assertEqual((reports[0][1], len(reports[0][2])), (False, 64))
        self.assertEqual((reports[1][1], len(reports[1][3])), (False, 64))
        # 32 calls are named; one more and the name says so.
        self.assertEqual(reports[34][3]["obj"].count("+"), 31)
        self.assertFalse(reports[34][3]["obj"].endswith("!"))
        self.assertEqual(reports[35][3]["obj"].count("+"), 31)
        self.assertTrue(reports[35][3]["obj"].endswith("!"))


if __name__ == "__main__":
    unittest.main()
