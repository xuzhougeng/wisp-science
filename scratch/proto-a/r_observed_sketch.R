# UNEXECUTED SKETCH (R is not installed on the prototype machine).
# How method 3 (kernel-reported dependencies) would fit r/kernel_worker.R,
# which evaluates each parsed expression with eval(expr, envir = runtime_env)
# and runtime_env's parent is globalenv().
#
# R has no cheap hook on symbol lookup (no equivalent of Python's dict-subclass
# globals), so reads come from codetools::findGlobals over the cell plus the
# bodies of session-defined closures it references ("lite" in the Python
# prototype); writes come from a before/after snapshot that is exact.

wisp_obs <- new.env(parent = emptyenv())

wisp_snapshot <- function() {
  list(
    runtime = as.list(runtime_env, all.names = TRUE),   # shallow: no copies
    global  = as.list(globalenv(), all.names = TRUE),   # `<<-`, assign(envir=globalenv()), .Random.seed
    search  = search(),                                   # library()/attach()
    par     = graphics::par(no.readonly = TRUE),
    dev     = tryCatch({                                  # persistent device across cells
      p <- grDevices::recordPlot(); list(grDevices::dev.cur(), length(p[[1L]]))
    }, error = function(e) NULL),
    wd      = getwd()
  )
}

# Content hash only for values that can change without being rebound:
# environments (incl. R6 / reference classes) and data.table (`:=`, set*()).
wisp_needs_deep <- function(x) {
  is.environment(x) || inherits(x, "data.table") || inherits(x, "R6") || methods::is(x, "envRefClass")
}
wisp_deep_hash <- function(x, budget = 64 * 1024^2) {
  if (is.environment(x)) x <- as.list(x, all.names = TRUE, sorted = TRUE)
  raw <- tryCatch(serialize(x, NULL), error = function(e) NULL)
  if (is.null(raw)) return(NA_character_)
  if (length(raw) > budget) return(NA_character_)       # unknown: mark uncertain
  if (requireNamespace("digest", quietly = TRUE)) digest::digest(raw, serialize = FALSE)
  else paste(length(raw), sum(as.integer(raw[seq(1L, length(raw), by = max(1L, length(raw) %/% 4096L))])))
}

wisp_static_reads <- function(code) {
  exprs <- parse(text = code, keep.source = FALSE)
  f <- function() NULL
  body(f) <- as.call(c(as.name("{"), as.list(exprs)))
  names <- codetools::findGlobals(f, merge = TRUE)
  # close over session-defined closures (call-time global reads)
  seen <- character()
  frontier <- intersect(names, ls(runtime_env, all.names = TRUE))
  while (length(frontier)) {
    n <- frontier[[1L]]; frontier <- frontier[-1L]
    if (n %in% seen) next
    seen <- c(seen, n)
    v <- get(n, envir = runtime_env)
    if (is.function(v) && identical(environment(v), runtime_env)) {
      more <- setdiff(codetools::findGlobals(v, merge = TRUE), names)
      names <- c(names, more)
      frontier <- c(frontier, intersect(more, ls(runtime_env, all.names = TRUE)))
    }
  }
  intersect(names, c(ls(runtime_env, all.names = TRUE), ls(globalenv(), all.names = TRUE)))
}

wisp_begin <- function(code) {
  wisp_obs$before <- wisp_snapshot()
  wisp_obs$reads <- tryCatch(wisp_static_reads(code), error = function(e) NA)
  wisp_obs$deep <- list()
  for (n in wisp_obs$reads) {
    v <- get0(n, envir = runtime_env)
    if (!is.null(v) && wisp_needs_deep(v)) wisp_obs$deep[[n]] <- wisp_deep_hash(v)
  }
}

wisp_finish <- function() {
  b <- wisp_obs$before; a <- wisp_snapshot()
  diff_env <- function(x, y) {
    keys <- union(names(x), names(y))
    keys[!vapply(keys, function(k) identical(x[[k]], y[[k]]), logical(1))]  # pointer-equal fast path
  }
  changed <- union(diff_env(b$runtime, a$runtime), diff_env(b$global, a$global))
  reads <- wisp_obs$reads
  # copy-on-modify: `df$x <- 1` rebinds df; if the cell read df it is a
  # mutation (keep earlier definer), otherwise a fresh bind (kill).
  mutates <- intersect(changed, reads)
  binds <- setdiff(changed, reads)
  unknown <- character()
  for (n in names(wisp_obs$deep)) {
    h <- wisp_deep_hash(get0(n, envir = runtime_env))
    if (is.na(h) || is.na(wisp_obs$deep[[n]])) unknown <- c(unknown, n)
    else if (!identical(h, wisp_obs$deep[[n]])) mutates <- union(mutates, n)
  }
  pseudo_w <- c(
    if (!identical(b$search, a$search)) "<search>",
    if (!identical(b$par, a$par)) "<par>",
    if (!identical(b$dev, a$dev)) "<dev>",
    if (!identical(b$wd, a$wd)) "<cwd>",
    if (".Random.seed" %in% changed) "<rng>"
  )
  list(reads = reads, binds = binds, mutates = union(mutates, pseudo_w),
       unknown = unknown, reads_complete = !anyNA(reads))
}
# In execute_cell(): wisp_begin(code) before evaluate_cell(), wisp_finish()
# in the same place the Python worker builds files_written (also on error:
# evaluate_cell() runs expressions one by one, so a part-failed cell's
# earlier effects are real and the snapshot diff records them).
