# Prototype B (throwaway): what an R kernel can observe about file reads.
#
# R has no audit hook. The closest in-process mechanism is base::trace() on the
# connection constructors (file, gzfile, bzfile, xzfile, url) plus a few entry
# points that bypass connections, and API-entry traces on package readers that
# open files in C/C++ (data.table::fread, readr/vroom, arrow, hdf5r).
#
# NOT RUN on the prototype machine: R is not installed there. Run with
#   Rscript scratch/proto-b/r/trace_reads.R /abs/scratch/dir > results/coverage_r.tsv
# Each case prints: case <TAB> connection_trace_seen <TAB> entry_trace_seen <TAB> error

args <- commandArgs(trailingOnly = TRUE)
work <- normalizePath(if (length(args)) args[[1]] else tempfile("protob-r-"), mustWork = FALSE)
dir.create(work, showWarnings = FALSE, recursive = TRUE)

seen <- new.env()
seen$conn <- character()
seen$entry <- character()
note_conn <- function(path) if (is.character(path) && length(path) == 1L) seen$conn <- c(seen$conn, path)
note_entry <- function(path) if (is.character(path) && length(path) == 1L) seen$entry <- c(seen$entry, path)

# --- Mechanism 1: trace connection constructors in the base namespace --------
# trace() edits the binding inside the locked base namespace, so calls from
# other base functions (read.table -> file, readRDS -> gzfile, load -> gzfile,
# source -> file/readLines) are seen too.
for (fn in c("file", "gzfile", "bzfile", "xzfile", "url")) {
  suppressMessages(trace(fn, where = baseenv(), print = FALSE,
                         tracer = bquote({
                           if (exists("description", inherits = FALSE)) note_conn(description)
                         })))
}

# --- Mechanism 2: API-entry traces for readers that open files natively ------
entry_targets <- list(
  data.table = c("fread"),
  readr = c("read_csv", "read_tsv", "read_delim", "read_lines"),
  vroom = c("vroom"),
  arrow = c("read_parquet", "read_feather", "read_csv_arrow", "open_dataset"),
  hdf5r = character(),  # H5File is an R6 generator; traced via $new below
  qs = c("qread"),
  fst = c("read_fst"),
  readxl = c("read_excel")
)
first_arg_tracer <- quote({
  a <- as.list(sys.call())[-1L]
  if (length(a)) {
    v <- tryCatch(eval(a[[1L]], parent.frame(2L)), error = function(e) NULL)
    if (is.character(v)) note_entry(v[[1L]])
  }
})
for (pkg in names(entry_targets)) {
  if (!requireNamespace(pkg, quietly = TRUE)) next
  for (fn in entry_targets[[pkg]]) {
    if (exists(fn, envir = asNamespace(pkg), inherits = FALSE)) {
      suppressMessages(trace(fn, where = asNamespace(pkg), print = FALSE, tracer = first_arg_tracer))
    }
  }
}
if (requireNamespace("hdf5r", quietly = TRUE)) {
  gen <- hdf5r::H5File
  orig_new <- gen$new
  unlockBinding("new", gen)
  gen$new <- function(filename, ...) { note_entry(filename); orig_new(filename, ...) }
  lockBinding("new", gen)
}

# --- Fixtures ----------------------------------------------------------------
p <- function(name) file.path(work, name)
df <- data.frame(a = 1:100, b = (1:100) * 2)
write.csv(df, p("t.csv"), row.names = FALSE)
saveRDS(df, p("t.rds"))
save(df, file = p("t.RData"))
writeLines("x <- 1", p("helper.R"))
con <- gzfile(p("t.csv.gz"), "w"); write.csv(df, con, row.names = FALSE); close(con)
if (requireNamespace("arrow", quietly = TRUE)) arrow::write_parquet(df, p("t.parquet"))
if (requireNamespace("hdf5r", quietly = TRUE)) {
  h <- hdf5r::H5File$new(p("t.h5"), mode = "w"); h[["x"]] <- 1:10; h$close_all()
}
seen$conn <- character(); seen$entry <- character()

cases <- list(
  "read.csv" = list(NULL, quote(read.csv(P)), "t.csv"),
  "read.csv .gz" = list(NULL, quote(read.csv(P)), "t.csv.gz"),
  "readLines" = list(NULL, quote(readLines(P)), "t.csv"),
  "scan" = list(NULL, quote(scan(P, what = "", sep = ",", quiet = TRUE)), "t.csv"),
  "readRDS" = list(NULL, quote(readRDS(P)), "t.rds"),
  "load" = list(NULL, quote(load(P, envir = new.env())), "t.RData"),
  "source" = list(NULL, quote(source(P, local = new.env())), "helper.R"),
  "sys.source" = list(NULL, quote(sys.source(P, envir = new.env())), "helper.R"),
  "readBin" = list(NULL, quote(readBin(P, "raw", 10)), "t.csv"),
  "file.copy (read side)" = list(NULL, quote(file.copy(P, paste0(P, ".copy"), overwrite = TRUE)), "t.csv"),
  "system('cat')" = list(NULL, quote(system(paste("cat", P), intern = TRUE)), "t.csv"),
  "data.table::fread" = list("data.table", quote(data.table::fread(P)), "t.csv"),
  "readr::read_csv" = list("readr", quote(readr::read_csv(P, show_col_types = FALSE)), "t.csv"),
  "arrow::read_parquet" = list("arrow", quote(arrow::read_parquet(P)), "t.parquet"),
  "arrow::read_csv_arrow" = list("arrow", quote(arrow::read_csv_arrow(P)), "t.csv"),
  "hdf5r::H5File" = list("hdf5r", quote({ h <- hdf5r::H5File$new(P, mode = "r"); h[["x"]][]; h$close_all() }), "t.h5"),
  "Matrix::readMM" = list("Matrix", quote(NULL), "t.mtx")
)

for (name in names(cases)) {
  c <- cases[[name]]
  if (!is.null(c[[1]]) && !requireNamespace(c[[1]], quietly = TRUE)) {
    cat(name, "SKIPPED", "", paste("missing", c[[1]]), sep = "\t"); cat("\n"); next
  }
  P <- p(c[[3]])
  if (!file.exists(P)) { cat(name, "SKIPPED", "", "no fixture", sep = "\t"); cat("\n"); next }
  seen$conn <- character(); seen$entry <- character()
  err <- tryCatch({ eval(c[[2]], list(P = P)); "" }, error = function(e) conditionMessage(e))
  hit <- function(v) any(normalizePath(v, mustWork = FALSE) == normalizePath(P))
  cat(name, if (hit(seen$conn)) "Y" else "-", if (hit(seen$entry)) "Y" else "-", substr(err, 1, 80), sep = "\t")
  cat("\n")
}
