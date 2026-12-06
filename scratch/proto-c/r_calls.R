# Extract function calls from R sources, in evaluation order (by call end
# position), for the prototype C tokenizer. Base R only (utils::getParseData).
#
# Usage: Rscript r_calls.R <in_dir> <out_tsv>
#   <in_dir> holds one <id>.R file per R step. Output rows:
#   id <TAB> kind <TAB> pkg <TAB> name
#   kind = call | library | fundef | parse_error
# Also writes <out_tsv>.exports: pkg <TAB> fn for the installed base/recommended
# packages, so unqualified calls can be resolved against attached packages.

args <- commandArgs(trailingOnly = TRUE)
in_dir <- args[[1]]
out_path <- args[[2]]
files <- sort(list.files(in_dir, pattern = "\\.R$", full.names = TRUE))
rows <- character(0)

for (f in files) {
  id <- sub("\\.R$", "", basename(f))
  p <- tryCatch(parse(file = f, keep.source = TRUE), error = function(e) NULL)
  if (is.null(p)) { rows <- c(rows, paste(id, "parse_error", "", "", sep = "\t")); next }
  d <- utils::getParseData(p)
  if (is.null(d) || nrow(d) == 0) next
  d <- d[order(d$line1, d$col1), ]
  by_id <- split(seq_len(nrow(d)), d$id)
  get_row <- function(i) d[by_id[[as.character(i)]], ]
  calls <- which(d$token == "SYMBOL_FUNCTION_CALL")
  out <- list()
  for (ci in calls) {
    fexpr <- d$parent[ci]
    sib <- d[d$parent == fexpr, ]
    pkg <- if (any(sib$token == "SYMBOL_PACKAGE")) sib$text[sib$token == "SYMBOL_PACKAGE"][1] else ""
    callexpr <- get_row(fexpr)$parent
    ce <- get_row(callexpr)
    key <- if (nrow(ce)) ce$line2 * 100000 + ce$col2 else d$line2[ci] * 100000 + d$col2[ci]
    name <- d$text[ci]
    kind <- "call"
    if (name %in% c("library", "require", "requireNamespace", "suppressPackageStartupMessages")) {
      # first SYMBOL or STR_CONST argument inside the call expression
      kids <- d[d$parent %in% d$id[d$parent == callexpr], ]
      arg <- kids[kids$token %in% c("SYMBOL", "STR_CONST"), ]
      if (name != "suppressPackageStartupMessages" && nrow(arg)) {
        kind <- "library"
        name <- gsub("[\"']", "", arg$text[1])
      }
    }
    out[[length(out) + 1]] <- list(key = key, row = paste(id, kind, pkg, name, sep = "\t"))
  }
  # user-defined functions: NAME <- function / NAME = function
  fun_tok <- which(d$token == "FUNCTION")
  for (fi in fun_tok) {
    fexpr <- d$parent[fi]
    assign_expr <- get_row(fexpr)$parent
    sib <- d[d$parent == assign_expr, ]
    if (any(sib$token %in% c("LEFT_ASSIGN", "EQ_ASSIGN"))) {
      lhs <- sib[sib$token == "expr", ][1, ]
      sym <- d[d$parent == lhs$id & d$token == "SYMBOL", ]
      if (nrow(sym)) out[[length(out) + 1]] <- list(key = 0, row = paste(id, "fundef", "", sym$text[1], sep = "\t"))
    }
  }
  if (length(out)) {
    keys <- vapply(out, function(x) x$key, numeric(1))
    rows <- c(rows, vapply(out[order(keys)], function(x) x$row, character(1)))
  }
}
writeLines(rows, out_path)

pk <- c("base", "stats", "utils", "graphics", "grDevices", "methods", "Matrix", "MASS")
ex <- character(0)
for (p in pk) {
  if (requireNamespace(p, quietly = TRUE)) ex <- c(ex, paste(p, getNamespaceExports(p), sep = "\t"))
}
writeLines(ex, paste0(out_path, ".exports"))
