# Prototype B (throwaway): what an R kernel can observe about file reads.
#
# R has no audit hook. The closest in-process mechanism is base::trace() on the
# connection constructors (file, gzfile, bzfile, xzfile, url), plus API-entry
# traces on package readers that open files in C/C++ (data.table::fread,
# readr/vroom, arrow, hdf5r, ...), recording the path argument.
#
# Run:  Rscript scratch/proto-b/r/trace_reads.R /abs/scratch/dir
# Output, one line per case:  case <TAB> conn <TAB> entry <TAB> error
# Before and after each case the script reads <dir>/.marks/<n>-begin / -end so
# r/run_r_coverage.py can split a Seatbelt report stream per case.

args <- commandArgs(trailingOnly = TRUE)
work <- normalizePath(if (length(args)) args[[1]] else tempfile("protob-r-"), mustWork = FALSE)
dir.create(file.path(work, ".marks"), showWarnings = FALSE, recursive = TRUE)
work <- normalizePath(work)

seen <- new.env()
seen$conn <- character()
seen$entry <- character()
seen$active <- FALSE
note_conn <- function(path) {
  if (seen$active && is.character(path) && length(path) == 1L) seen$conn <- c(seen$conn, path)
}
note_entry_frame <- function(frame) {
  if (!seen$active) return(invisible())
  for (n in c("file", "input", "sources", "path", "x", "filename")) {
    if (exists(n, envir = frame, inherits = FALSE)) {
      v <- tryCatch(get(n, envir = frame, inherits = FALSE), error = function(e) NULL)
      if (is.character(v) && length(v) >= 1L) {
        seen$entry <- c(seen$entry, v[[1L]])
        return(invisible())
      }
    }
  }
}

# --- Mechanism 1: trace connection constructors in the base namespace --------
# The tracer runs inside base functions, which cannot see globals, so the
# recorder is inlined into the tracer expression as a function object.
for (fn in c("file", "gzfile", "bzfile", "xzfile", "url")) {
  suppressMessages(trace(fn, where = baseenv(), print = FALSE,
                         tracer = bquote(.(note_conn)(description))))
}

# --- Mechanism 2: API-entry traces for readers that open files natively ------
entry_targets <- list(
  data.table = c("fread"),
  readr = c("read_csv", "read_tsv", "read_delim", "read_lines", "read_file"),
  vroom = c("vroom"),
  arrow = c("read_parquet", "read_feather", "read_csv_arrow", "open_dataset", "read_ipc_file"),
  qs = c("qread"),
  fst = c("read_fst"),
  readxl = c("read_excel")
)
entry_tracer <- bquote(.(note_entry_frame)(environment()))
traced <- character()
for (pkg in names(entry_targets)) {
  if (!requireNamespace(pkg, quietly = TRUE)) next
  for (fn in entry_targets[[pkg]]) {
    if (exists(fn, envir = asNamespace(pkg), inherits = FALSE)) {
      ok <- tryCatch({
        suppressMessages(trace(fn, where = asNamespace(pkg), print = FALSE, tracer = entry_tracer))
        TRUE
      }, error = function(e) FALSE)
      if (ok) traced <- c(traced, paste0(pkg, "::", fn))
    }
  }
}
if (requireNamespace("hdf5r", quietly = TRUE)) {
  gen <- hdf5r::H5File
  orig_new <- gen$new
  unlockBinding("new", gen)
  gen$new <- function(filename, ...) { note_conn_entry <- filename; note_entry_frame(environment()); orig_new(filename, ...) }
  lockBinding("new", gen)
  traced <- c(traced, "hdf5r::H5File$new")
}
cat("#traced\t", paste(traced, collapse = ","), "\n", sep = "")

# --- Fixtures ----------------------------------------------------------------
p <- function(name) file.path(work, name)
df <- data.frame(a = 1:100, b = (1:100) * 2)
write.csv(df, p("t.csv"), row.names = FALSE)
saveRDS(df, p("t.rds"))
save(df, file = p("t.RData"))
writeLines("x <- 1", p("helper.R"))
con <- gzfile(p("t.csv.gz"), "w"); write.csv(df, con, row.names = FALSE); close(con)
Matrix::writeMM(Matrix::Matrix(c(1, 0, 0, 2), 2, sparse = TRUE), p("t.mtx"))
if (requireNamespace("arrow", quietly = TRUE)) {
  arrow::write_parquet(df, p("t.parquet"))
  arrow::write_feather(df, p("t.feather"))
}
if (requireNamespace("hdf5r", quietly = TRUE)) {
  h <- hdf5r::H5File$new(p("t.h5"), mode = "w"); h[["x"]] <- 1:10; h$close_all()
}

cases <- list(
  "read.csv" = list(NULL, quote(read.csv(P)), "t.csv"),
  "read.csv .gz" = list(NULL, quote(read.csv(P)), "t.csv.gz"),
  "read.table" = list(NULL, quote(read.table(P, sep = ",", header = TRUE)), "t.csv"),
  "readLines" = list(NULL, quote(readLines(P)), "t.csv"),
  "scan" = list(NULL, quote(scan(P, what = "", sep = ",", quiet = TRUE)), "t.csv"),
  "readRDS" = list(NULL, quote(readRDS(P)), "t.rds"),
  "load" = list(NULL, quote(load(P, envir = new.env())), "t.RData"),
  "source" = list(NULL, quote(source(P, local = new.env())), "helper.R"),
  "sys.source" = list(NULL, quote(sys.source(P, envir = new.env())), "helper.R"),
  "readBin" = list(NULL, quote(readBin(P, "raw", 10)), "t.csv"),
  "readChar" = list(NULL, quote(readChar(P, 10)), "t.csv"),
  "file.copy (read side)" = list(NULL, quote(file.copy(P, paste0(P, ".copy"), overwrite = TRUE)), "t.csv"),
  "Matrix::readMM" = list("Matrix", quote(Matrix::readMM(P)), "t.mtx"),
  "system('cat')" = list(NULL, quote(system(paste("cat", shQuote(P)), intern = TRUE)), "t.csv"),
  "system2 Rscript child" = list(NULL, quote(system2(file.path(R.home("bin"), "Rscript"), c("-e", shQuote(sprintf("invisible(readLines('%s'))", P))), stdout = TRUE)), "t.csv"),
  "data.table::fread" = list("data.table", quote(data.table::fread(P)), "t.csv"),
  "data.table::fread (file=)" = list("data.table", quote(data.table::fread(file = P)), "t.csv"),
  "readr::read_csv" = list("readr", quote(readr::read_csv(P, show_col_types = FALSE, progress = FALSE)), "t.csv"),
  "readr::read_csv .gz" = list("readr", quote(readr::read_csv(P, show_col_types = FALSE, progress = FALSE)), "t.csv.gz"),
  "readr::read_lines" = list("readr", quote(readr::read_lines(P)), "t.csv"),
  "arrow::read_parquet" = list("arrow", quote(arrow::read_parquet(P)), "t.parquet"),
  "arrow::read_feather" = list("arrow", quote(arrow::read_feather(P)), "t.feather"),
  "arrow::read_csv_arrow" = list("arrow", quote(arrow::read_csv_arrow(P)), "t.csv"),
  "arrow::open_dataset" = list("arrow", quote(as.data.frame(arrow::open_dataset(P))), "t.parquet"),
  "hdf5r::H5File" = list("hdf5r", quote({ h <- hdf5r::H5File$new(P, mode = "r"); h[["x"]][]; h$close_all() }), "t.h5")
)

i <- 0L
for (name in names(cases)) {
  i <- i + 1L
  c <- cases[[name]]
  if (!is.null(c[[1]]) && !requireNamespace(c[[1]], quietly = TRUE)) {
    cat(name, "SKIPPED", "", paste("missing", c[[1]]), sep = "\t"); cat("\n"); next
  }
  P <- p(c[[3]])
  if (!file.exists(P)) { cat(name, "SKIPPED", "", "no fixture", sep = "\t"); cat("\n"); next }
  mark <- file.path(work, ".marks", sprintf("%02d", i))
  writeLines(name, paste0(mark, "-begin")); writeLines("", paste0(mark, "-end"))
  invisible(readBin(paste0(mark, "-begin"), "raw", 1))  # sentinel (not traced: not active yet)
  seen$conn <- character(); seen$entry <- character(); seen$active <- TRUE
  err <- tryCatch({ eval(c[[2]], list(P = P)); "" }, error = function(e) conditionMessage(e))
  seen$active <- FALSE
  invisible(readBin(paste0(mark, "-end"), "raw", 1))
  hit <- function(v) length(v) > 0L && any(normalizePath(v, mustWork = FALSE) == normalizePath(P))
  cat(name, if (hit(seen$conn)) "Y" else "-", if (hit(seen$entry)) "Y" else "-",
      gsub("[\t\n]", " ", substr(err, 1, 80)), sep = "\t")
  cat("\n")
}
