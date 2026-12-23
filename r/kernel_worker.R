#!/usr/bin/env Rscript

# Persistent R execution over Wisp's versioned JSON-lines protocol.
# stdout is reserved for protocol frames; user output is captured in results.

MAX_OUTPUT_SIZE <- 1024L * 1024L
MAX_OBJECTS <- 200L
MAX_NAME_SIZE <- 256L
MAX_META_SIZE <- 160L
protocol_in <- file("stdin", open = "r", encoding = "UTF-8")
protocol_out <- stdout()

if (!requireNamespace("jsonlite", quietly = TRUE)) {
  cat(
    '{"type":"startup_error","error":"R package \'jsonlite\' is required; install it in the selected R environment"}\n',
    file = protocol_out
  )
  flush(protocol_out)
  quit(save = "no", status = 78L, runLast = FALSE)
}

emit_frame <- function(frame) {
  cat(
    jsonlite::toJSON(frame, auto_unbox = TRUE, null = "null", digits = NA),
    "\n",
    sep = "",
    file = protocol_out
  )
  flush(protocol_out)
}

truncate_text <- function(text) {
  text <- paste(text, collapse = "\n")
  size <- nchar(text, type = "bytes")
  if (is.na(size) || size <= MAX_OUTPUT_SIZE) {
    return(text)
  }

  bytes <- charToRaw(enc2utf8(text))
  head <- rawToChar(bytes[seq_len(MAX_OUTPUT_SIZE)])
  head <- iconv(head, from = "UTF-8", to = "UTF-8", sub = "")
  if (is.na(head)) {
    head <- ""
  }
  paste0(head, "\n... (truncated, ", size - MAX_OUTPUT_SIZE, " bytes omitted)")
}

runtime_env <- new.env(parent = globalenv())

object_summary <- function(value) {
  dimensions <- dim(value)
  if (!is.null(dimensions) && length(dimensions) > 0L) {
    return(paste(dimensions, collapse = " × "))
  }
  if (is.atomic(value) && length(value) == 1L && !is.object(value)) {
    rendered <- as.character(value)
    if (nchar(rendered, type = "bytes") <= 80L) {
      return(rendered)
    }
  }
  if (is.environment(value)) {
    return(paste0(length(ls(envir = value, all.names = TRUE)), " bindings"))
  }
  if (is.list(value)) {
    return(paste0(length(value), " items"))
  }
  if (is.atomic(value) && length(value) > 1L) {
    return(paste0(length(value), " values"))
  }
  ""
}

inspect_runtime <- function() {
  names <- sort(ls(envir = runtime_env, all.names = FALSE))
  visible_names <- head(names, MAX_OBJECTS)
  objects <- lapply(visible_names, function(name) {
    tryCatch({
      value <- get(name, envir = runtime_env, inherits = FALSE)
      classes <- class(value)
      size <- if (is.atomic(value) || is.data.frame(value)) {
        tryCatch(as.numeric(object.size(value)), error = function(condition) NULL)
      } else {
        NULL
      }
      list(
        name = substr(name, 1L, MAX_NAME_SIZE),
        typeName = substr(
          if (length(classes) > 0L) classes[[1L]] else typeof(value),
          1L,
          MAX_META_SIZE
        ),
        summary = substr(object_summary(value), 1L, MAX_META_SIZE),
        sizeBytes = size
      )
    }, error = function(condition) {
      list(
        name = substr(name, 1L, MAX_NAME_SIZE),
        typeName = "unavailable",
        summary = substr(conditionMessage(condition), 1L, MAX_META_SIZE),
        sizeBytes = NULL
      )
    })
  })
  list(objects = objects, totalCount = length(names))
}

# Plotting must never open a desktop window. Users can still call png(), pdf(),
# ggsave(), or another explicit file device for context-local artifacts. The
# implicit device keeps its display list enabled so each cell's current plot
# can be snapshotted for the workbench plots pane without closing the device —
# incremental drawing (plot() now, lines() in a later cell) keeps working.
plot_state <- new.env(parent = emptyenv())
plot_state$devices <- integer()
plot_state$last_snapshot <- NULL

wisp_default_device <- function(...) {
  grDevices::pdf(file = NULL)
  grDevices::dev.control(displaylist = "enable")
  plot_state$devices <- c(plot_state$devices, grDevices::dev.cur())
}
options(device = wisp_default_device)

# Base64 PNG of the implicit device's current plot, or character() when there
# is nothing new. Only devices opened by wisp_default_device are snapshotted:
# a user's own png()/pdf() device already writes their chosen file. Re-emitting
# an unchanged display list is suppressed so a plot-free cell after a plotting
# cell reports no plots.
collect_plots <- function() {
  current <- grDevices::dev.cur()
  if (current == 1L || !(current %in% plot_state$devices)) {
    return(character())
  }
  snapshot <- tryCatch(grDevices::recordPlot(), error = function(condition) NULL)
  if (is.null(snapshot) || is.null(snapshot[[1L]])) {
    return(character())
  }
  file <- tempfile(fileext = ".png")
  on.exit(unlink(file), add = TRUE)
  rendered <- tryCatch(
    {
      grDevices::png(filename = file, width = 896L, height = 632L, res = 108L)
      replay_device <- grDevices::dev.cur()
      grDevices::replayPlot(snapshot)
      grDevices::dev.off(replay_device)
      file.exists(file) && file.size(file) > 0L
    },
    error = function(condition) {
      if (grDevices::dev.cur() != current) {
        try(grDevices::dev.off(), silent = TRUE)
      }
      FALSE
    }
  )
  if (current %in% grDevices::dev.list()) {
    grDevices::dev.set(current)
  }
  if (!isTRUE(rendered)) {
    return(character())
  }
  encoded <- jsonlite::base64_enc(readBin(file, what = "raw", n = file.size(file)))
  encoded <- gsub("[\r\n]", "", encoded)
  if (identical(encoded, plot_state$last_snapshot)) {
    return(character())
  }
  plot_state$last_snapshot <- encoded
  encoded
}

# This R and the packages loaded in it, as sessionInfo() would name them. NULL
# when they cannot be listed.
runtime_environment <- function() {
  tryCatch(
    list(
      language = "r",
      version = paste(R.version$major, R.version$minor, sep = "."),
      platform = R.version$platform,
      packages = lapply(
        sort(loadedNamespaces(), method = "radix"),
        function(name) {
          list(
            name = name,
            version = as.character(getNamespaceVersion(name))[[1L]]
          )
        }
      )
    ),
    error = function(condition) NULL
  )
}

# What a call takes from the session's memory. The files a call opens say
# nothing of `obj` that an earlier call loaded, so every call says which names
# of the session its code reads without binding them first and, for each of
# them, the call that bound the name last and every later call that may have
# changed what it holds. For a plain vector that is a call that assigns to it.
# For anything else it is every call that names it: nothing here can see
# whether `f(obj)` left the object as it was, so a call that only looked is
# listed with the ones that changed it.
#
# This is read from the code and not watched. Where the code can bind or read
# a name without spelling it out (`assign`, `get`, `eval`, `<<-`, `load`, a
# `source` that cannot be followed), the call is said to have had every name
# in hand and its report is marked incomplete.
MAX_SESSION_NAMES <- 64L
MAX_SESSION_CALLS <- 32L
MAX_SOURCED_FILES <- 16L
MAX_SOURCED_SIZE <- 512L * 1024L
MAX_SOURCED_DEPTH <- 4L
MAX_FOLLOWED_NAMES <- 4096L

# Code that names one of these can bind or read any name of the session.
SESSION_UNSEEN <- c(
  "assign", "delayedAssign", "makeActiveBinding", "<<-", "eval", "evalq",
  "eval.parent", "parse", "str2lang", "str2expression", "get", "get0", "mget",
  "dynGet", "load", "sys.source", "attach", "list2env", "environment",
  "parent.frame", "parent.env", "sys.frame", "sys.function", "globalenv",
  ".GlobalEnv", "topenv", "as.environment", "env_bind", "env_poke", "setwd",
  "save.image"
)
# Code that names one of these goes on from what an earlier call drew.
SESSION_DRAWN <- c(
  "last_plot", "dev.copy", "dev.print", "dev.copy2pdf", "dev.copy2eps",
  "savePlot", "recordPlot", "replayPlot"
)
# A text given to one of these is the name of a variable.
SESSION_BY_NAME <- c("save", "as.name", "as.symbol", "sym", "syms", "aes_string")
SESSION_SOURCE_OPTIONS <- c(
  "echo", "verbose", "encoding", "print.eval", "keep.source",
  "max.deparse.length", "spaced", "prompt.echo", "continue.echo", "skip.echo",
  "width.cutoff", "deparseCtrl"
)
# What R itself keeps beside the user's names.
SESSION_HIDDEN <- c(".Random.seed", ".Last.value", ".Traceback", ".Device", ".Devices")
SESSION_PLAIN_ATTRIBUTES <- c("names", "dim", "dimnames", "levels", "class", "tzone", "units")
SESSION_PLAIN_CLASSES <- c("factor", "Date", "POSIXct", "POSIXt", "difftime")

session_state <- new.env(parent = emptyenv())
session_state$boot <- sprintf(
  "%06x%06x",
  Sys.getpid() %% 16777216L,
  as.integer(as.numeric(Sys.time()) %% 16777216)
)
session_state$count <- 0L
# name -> the call that bound it last
session_state$made <- new.env(parent = emptyenv())
# name -> the calls that may have changed what it holds since
session_state$held <- new.env(parent = emptyenv())
# name of something that runs code -> the names the call that bound it named
session_state$reads <- new.env(parent = emptyenv())
# names of what runs code that a call bound which could not be seen into
session_state$unseen <- new.env(parent = emptyenv())
# name -> the names of what is shared by reference that it may be another
# name for
session_state$shares <- new.env(parent = emptyenv())
session_state$worker <- character()
session_state$cell <- NULL

session_has <- function(set, name) {
  exists(name, envir = set, inherits = FALSE)
}

session_drop <- function(name, kinds) {
  for (kind in kinds) {
    if (session_has(session_state[[kind]], name)) {
      rm(list = name, envir = session_state[[kind]])
    }
  }
}

# The names of the session: the cell's own environment and the global one that
# `source()` writes to, without what the worker itself keeps there.
session_names <- function() {
  global <- setdiff(ls(globalenv(), all.names = TRUE), session_state$worker)
  setdiff(unique(c(ls(runtime_env, all.names = TRUE), global)), SESSION_HIDDEN)
}

# What a name of the session holds, or NULL when reading it would run code.
session_value <- function(name) {
  for (where in list(runtime_env, globalenv())) {
    if (exists(name, envir = where, inherits = FALSE)) {
      if (bindingIsActive(name, where)) {
        return(NULL)
      }
      return(tryCatch(
        get(name, envir = where, inherits = FALSE),
        error = function(condition) NULL
      ))
    }
  }
  NULL
}

# A vector of numbers, texts or the like, or a function: what only an
# assignment changes.
session_plain <- function(name) {
  for (where in list(runtime_env, globalenv())) {
    if (exists(name, envir = where, inherits = FALSE) && bindingIsActive(name, where)) {
      return(FALSE)
    }
  }
  value <- session_value(name)
  if (is.null(value) || is.function(value)) {
    return(TRUE)
  }
  is.atomic(value) &&
    all(names(attributes(value)) %in% SESSION_PLAIN_ATTRIBUTES) &&
    (!is.object(value) || all(class(value) %in% SESSION_PLAIN_CLASSES))
}

# What is changed in place for every name it has: an environment, which an R6
# object is as well, a data.table, a pointer, or a list that holds one of them.
session_by_reference <- function(value) {
  direct <- function(item) {
    is.environment(item) || inherits(item, "data.table") || typeof(item) == "externalptr"
  }
  if (direct(value)) {
    return(TRUE)
  }
  if (is.list(value) && !is.data.frame(value)) {
    if (length(value) > 1000L) {
      return(TRUE)
    }
    return(any(vapply(unclass(value), direct, logical(1))))
  }
  FALSE
}

# Whether a value can run code of the session when it is used later: a
# function, or something that commonly holds one.
session_runs_code <- function(value) {
  if (is.function(value) || is.environment(value)) {
    return(TRUE)
  }
  if (is.list(value) && !is.data.frame(value)) {
    if (length(value) > 1000L) {
      return(TRUE)
    }
    return(any(vapply(
      unclass(value),
      function(item) is.function(item) || is.environment(item),
      logical(1)
    )))
  }
  FALSE
}

# The file of `source("<path>")` when the call says nothing that changes where
# or from which folder the file is evaluated; NULL otherwise.
session_sourced_path <- function(expression) {
  arguments <- as.list(expression)[-1L]
  tags <- names(arguments)
  if (is.null(tags)) {
    tags <- rep("", length(arguments))
  }
  path <- NULL
  for (index in seq_along(arguments)) {
    argument <- arguments[[index]]
    if (missing(argument)) {
      return(NULL)
    }
    tag <- tags[[index]]
    if (identical(tag, "file") || (!nzchar(tag) && index == 1L)) {
      if (!is.character(argument) || length(argument) != 1L || is.na(argument)) {
        return(NULL)
      }
      path <- argument
    } else if (!(tag %in% SESSION_SOURCE_OPTIONS)) {
      return(NULL)
    }
  }
  path
}

# The variable an assignment changes: `x` for `names(x)[2] <- value`.
session_assigned <- function(target) {
  while (is.call(target) && length(target) >= 2L) {
    target <- target[[2L]]
    if (missing(target)) {
      return(NULL)
    }
  }
  if (is.symbol(target)) {
    return(as.character(target))
  }
  if (is.character(target) && length(target) == 1L && !is.na(target)) {
    return(target)
  }
  NULL
}

session_note <- function(set, name) {
  if (!is.na(name) && nzchar(name) && nchar(name, type = "bytes") <= MAX_NAME_SIZE) {
    assign(name, TRUE, envir = set)
  }
}

session_reading <- function() {
  into <- new.env(parent = emptyenv())
  for (kind in c("names", "called", "texts", "by_name", "assigned")) {
    into[[kind]] <- new.env(parent = emptyenv())
  }
  into$drawn <- FALSE
  into
}

# Reads one piece of code into `into`: the names it holds, by how it uses
# them. `found` counts the files followed for the whole cell.
session_walk <- function(expression, into, found, depth, by_name = FALSE) {
  if (is.symbol(expression)) {
    session_note(into$names, as.character(expression))
    return(invisible(NULL))
  }
  if (is.character(expression)) {
    for (text in expression) {
      session_note(if (by_name) into$by_name else into$texts, text)
    }
    return(invisible(NULL))
  }
  if (is.pairlist(expression) || is.expression(expression)) {
    for (index in seq_along(expression)) {
      part <- expression[[index]]
      if (!missing(part)) {
        session_walk(part, into, found, depth, by_name)
      }
    }
    return(invisible(NULL))
  }
  if (!is.call(expression)) {
    return(invisible(NULL))
  }
  head <- expression[[1L]]
  parts <- seq_along(expression)[-1L]
  called <- session_called(head)
  if (is.null(called)) {
    session_walk(head, into, found, depth, by_name)
  } else {
    session_note(into$called, called)
    if (!is.symbol(head)) {
      # `pkg::name(...)`: a function of a package, whatever the session holds.
    } else if (called %in% c("$", "@") && length(expression) == 3L) {
      # `obj$field` names a part of `obj` and no variable.
      parts <- 2L
    } else if (called %in% c("::", ":::") && length(expression) == 3L) {
      member <- expression[[3L]]
      if (is.symbol(member) || is.character(member)) {
        session_note(into$called, as.character(member)[[1L]])
      }
      parts <- integer()
    } else if (identical(called, "function") && length(expression) >= 3L) {
      session_walk_function(expression, into, found, depth, by_name)
      return(invisible(NULL))
    } else if (identical(called, "for") && length(expression) == 4L) {
      # The loop binds its variable before its body reads it.
      variable <- as.character(expression[[2L]])
      session_note(into$assigned, variable)
      session_walk(expression[[3L]], into, found, depth, by_name)
      body <- session_reading()
      session_walk(expression[[4L]], body, found, depth, by_name)
      session_merge(into, body, variable)
      return(invisible(NULL))
    } else if (called %in% c("<-", "=", "<<-")) {
      target <- session_assigned(expression[[2L]])
      if (!is.null(target)) {
        session_note(into$assigned, target)
        session_note(into$names, target)
      }
    } else if (grepl("^%.*(<|->).*%$", called) && length(expression) == 3L) {
      # An operator a package assigns with, such as `%<>%` or `%<-%`: every
      # name on the side it assigns to may be bound.
      side <- session_reading()
      session_walk(expression[[if (grepl("<", called, fixed = TRUE)) 2L else 3L]], side, found, depth)
      for (name in ls(side$names, all.names = TRUE)) {
        session_note(into$assigned, name)
      }
    }
    if (identical(called, "source")) {
      path <- session_sourced_path(expression)
      if (is.null(path) || !session_follow(path, into, found, depth, FALSE)) {
        session_note(into$called, "eval")
      }
    } else if (identical(called, "ggsave")) {
      # Without a plot of its own it saves the last one that was shown.
      tags <- names(expression)[-1L]
      if (is.null(tags)) {
        tags <- rep("", length(expression) - 1L)
      }
      if (!("plot" %in% tags) && sum(!nzchar(tags)) < 2L) {
        into$drawn <- TRUE
      }
    }
    if (called %in% SESSION_BY_NAME) {
      by_name <- TRUE
    }
  }
  for (index in parts) {
    part <- expression[[index]]
    if (!missing(part)) {
      session_walk(part, into, found, depth, by_name)
    }
  }
  invisible(NULL)
}

# Adds what `from` read to `into`, without the names in `local`, which the
# code bound itself before it read them.
session_merge <- function(into, from, local) {
  for (kind in c("names", "called", "assigned", "texts", "by_name")) {
    names <- ls(from[[kind]], all.names = TRUE)
    if (kind %in% c("names", "called", "assigned")) {
      names <- setdiff(names, local)
    }
    for (name in names) {
      assign(name, TRUE, envir = into[[kind]])
    }
  }
  if (isTRUE(from$drawn)) {
    into$drawn <- TRUE
  }
  invisible(NULL)
}

# Reads `function(arguments) body`: its arguments are its own, and so is a
# name that a statement of its body binds before a later one reads it. Its
# last part is where it was written, and no code.
session_walk_function <- function(expression, into, found, depth, by_name) {
  arguments <- expression[[2L]]
  local <- if (is.null(arguments)) character() else names(arguments)
  defaults <- session_reading()
  session_walk(arguments, defaults, found, depth, by_name)
  session_merge(into, defaults, local)
  body <- expression[[3L]]
  statements <- if (is.call(body) && identical(body[[1L]], quote(`{`))) {
    as.list(body)[-1L]
  } else {
    list(body)
  }
  for (statement in statements) {
    target <- session_target(statement)
    piece <- session_reading()
    session_walk(
      if (is.null(target)) statement else statement[[3L]],
      piece, found, depth, by_name
    )
    session_merge(into, piece, local)
    if (!is.null(target)) {
      local <- c(local, target)
    }
  }
  invisible(NULL)
}

# The function a call names: `f` for `f(x)` and for `pkg::f(x)`, NULL when the
# call works out what to call.
session_called <- function(head) {
  if (is.symbol(head)) {
    return(as.character(head))
  }
  if (
    is.call(head) && length(head) == 3L && is.symbol(head[[1L]]) &&
      as.character(head[[1L]]) %in% c("::", ":::") && is.symbol(head[[3L]])
  ) {
    return(as.character(head[[3L]]))
  }
  NULL
}

# The name a statement binds when it is `name <- value` and nothing else.
session_target <- function(expression) {
  if (!is.call(expression) || length(expression) != 3L || !is.symbol(expression[[1L]])) {
    return(NULL)
  }
  if (!(as.character(expression[[1L]]) %in% c("<-", "="))) {
    return(NULL)
  }
  target <- expression[[2L]]
  if (is.symbol(target)) {
    return(as.character(target))
  }
  if (is.character(target) && length(target) == 1L && !is.na(target) && nzchar(target)) {
    return(target)
  }
  NULL
}

# Reads the statements of a cell, or of a file that one of them sources, in
# order. A `name <- value` among them binds for certain once the statement of
# the cell it belongs to has run.
session_statements <- function(expressions, found, depth) {
  for (expression in as.list(expressions)) {
    if (is.call(expression) && identical(session_called(expression[[1L]]), "source")) {
      path <- session_sourced_path(expression)
      if (!is.null(path) && session_follow(path, NULL, found, depth, TRUE)) {
        # The statements of the file stand where the call does.
        next
      }
    }
    target <- session_target(expression)
    into <- session_reading()
    session_walk(if (is.null(target)) expression else expression[[3L]], into, found, depth)
    found$statements[[length(found$statements) + 1L]] <- list(
      into = into,
      target = target,
      top = found$top
    )
  }
  invisible(NULL)
}

# Reads a sourced file in place of the call: as statements of the cell when
# the call is one, else for the names it holds. FALSE when it cannot be read
# as code, and the call is then one that cannot be seen into.
session_follow <- function(path, into, found, depth, statements) {
  if (depth >= MAX_SOURCED_DEPTH || found$files >= MAX_SOURCED_FILES) {
    return(FALSE)
  }
  size <- suppressWarnings(file.size(path))
  if (is.na(size) || size > MAX_SOURCED_SIZE || dir.exists(path)) {
    return(FALSE)
  }
  expressions <- tryCatch(
    suppressWarnings(parse(file = path, keep.source = FALSE)),
    error = function(condition) NULL
  )
  if (is.null(expressions)) {
    return(FALSE)
  }
  found$files <- found$files + 1L
  if (statements) {
    session_statements(expressions, found, depth + 1L)
  } else {
    session_walk(expressions, into, found, depth + 1L)
  }
  TRUE
}

# Before a cell runs: what its code takes from the session.
session_begin <- function(expressions) {
  session_state$cell <- NULL
  before <- session_names()
  known <- new.env(parent = emptyenv())
  for (name in before) {
    assign(name, TRUE, envir = known)
  }
  found <- new.env(parent = emptyenv())
  found$files <- 0L
  found$statements <- list()
  for (index in seq_along(expressions)) {
    found$top <- index
    session_statements(expressions[index], found, 0L)
  }

  functions <- new.env(parent = emptyenv())
  is_function <- function(name) {
    if (!session_has(functions, name)) {
      assign(name, is.function(session_value(name)), envir = functions)
    }
    get(name, envir = functions, inherits = FALSE)
  }
  bound <- new.env(parent = emptyenv())
  read <- new.env(parent = emptyenv())
  named <- new.env(parent = emptyenv())
  assigned <- new.env(parent = emptyenv())
  spelled <- new.env(parent = emptyenv())
  written <- list()
  unseen <- FALSE
  partial <- length(setdiff(grDevices::dev.list(), plot_state$devices)) > 0L
  for (statement in found$statements) {
    into <- statement$into
    names <- ls(into$names, all.names = TRUE)
    called <- ls(into$called, all.names = TRUE)
    texts <- ls(into$texts, all.names = TRUE)
    if (any(c(names, called, texts) %in% SESSION_UNSEEN)) {
      unseen <- TRUE
    }
    if (isTRUE(into$drawn) || any(c(names, called) %in% SESSION_DRAWN)) {
      partial <- TRUE
    }
    # A call or a text names a variable only when that variable is a function.
    maybe <- intersect(setdiff(c(called, texts), names), before)
    names <- c(names, ls(into$by_name, all.names = TRUE))
    names <- unique(c(names, maybe[vapply(maybe, is_function, logical(1))]))
    names <- names[vapply(names, session_has, logical(1), set = known)]
    # What runs code of the session reads, when it is used, the names that the
    # call that bound it named.
    waiting <- names
    while (length(waiting) > 0L) {
      name <- waiting[[1L]]
      waiting <- waiting[-1L]
      if (session_has(bound, name)) {
        next
      }
      if (session_has(session_state$unseen, name)) {
        unseen <- TRUE
      }
      inside <- session_state$reads[[name]]
      fresh <- setdiff(inside[vapply(inside, session_has, logical(1), set = known)], names)
      if (length(names) + length(fresh) > MAX_FOLLOWED_NAMES) {
        partial <- TRUE
        break
      }
      names <- c(names, fresh)
      waiting <- c(waiting, fresh)
    }
    for (name in names) {
      assign(name, TRUE, envir = named)
      if (!session_has(bound, name)) {
        assign(name, TRUE, envir = read)
      }
    }
    # Kept for the functions this call defines, which may read a name that
    # is bound later.
    own <- unique(unlist(lapply(
      c("names", "called", "by_name"),
      function(kind) ls(into[[kind]], all.names = TRUE)
    )))
    for (name in own) {
      assign(name, TRUE, envir = spelled)
    }
    if (!is.null(statement$target)) {
      written[[length(written) + 1L]] <- utils::head(own, MAX_FOLLOWED_NAMES)
    }
    for (name in ls(into$assigned, all.names = TRUE)) {
      assign(name, TRUE, envir = assigned)
    }
    if (!is.null(statement$target)) {
      assign(statement$target, TRUE, envir = bound)
    }
  }

  reads <- sort(ls(read, all.names = TRUE), method = "radix")
  uses <- lapply(reads, function(name) {
    made <- session_state$made[[name]]
    calls <- unique(c(made, session_state$held[[name]]))
    list(
      name = name,
      calls = I(as.character(utils::head(calls, MAX_SESSION_CALLS))),
      # Bound before the session was watched, or by more calls than are named.
      complete = !is.null(made) && length(calls) <= MAX_SESSION_CALLS
    )
  })
  # A call that names a plain vector without assigning to it only looked.
  held <- union(ls(named, all.names = TRUE), intersect(ls(assigned, all.names = TRUE), before))
  held <- held[vapply(
    held,
    function(name) session_has(assigned, name) || !session_plain(name),
    logical(1)
  )]
  # What a call that cannot be seen into may have got hold of.
  reach <- if (unseen) before else held
  shared <- reach[vapply(
    reach,
    function(name) session_by_reference(session_value(name)),
    logical(1)
  )]
  targets <- unlist(lapply(found$statements, function(statement) statement$target))
  tops <- vapply(found$statements, function(statement) statement$top, integer(1))
  session_state$cell <- list(
    call = paste0(session_state$boot, ":", session_state$count),
    before = before,
    targets = targets,
    tops = tops[!vapply(found$statements, function(s) is.null(s$target), logical(1))],
    # What the statement that binds each of `targets` names, and the call.
    written = written,
    spelled = utils::head(ls(spelled, all.names = TRUE), MAX_FOLLOWED_NAMES),
    held = held,
    shared = shared,
    unseen = unseen,
    partial = partial,
    uses = uses
  )
  invisible(NULL)
}

# After a cell ran its first `completed` statements: what it bound, kept for
# the calls that follow, and the report for this one. NULL when the code could
# not be read.
session_finish <- function(completed) {
  cell <- session_state$cell
  session_state$cell <- NULL
  if (is.null(cell)) {
    return(NULL)
  }
  after <- session_names()
  bound <- cell$targets[cell$tops <= completed]
  sets <- intersect(unique(c(bound, setdiff(after, cell$before))), after)
  sets <- sort(sets, method = "radix")
  held <- if (cell$unseen) intersect(cell$before, after) else cell$held
  # What is shared by reference changes for all its names at once: a call
  # that had one of them in hand had the others too, and a name it bound may
  # be one more.
  shared <- unique(c(
    intersect(held, cell$shared),
    unlist(lapply(held, function(name) session_state$shares[[name]]))
  ))
  if (length(shared) > 0L) {
    others <- ls(session_state$shares, all.names = TRUE)
    others <- others[vapply(
      others,
      function(name) any(session_state$shares[[name]] %in% shared),
      logical(1)
    )]
    held <- intersect(unique(c(held, shared, others)), after)
  }
  for (name in setdiff(held, sets)) {
    calls <- session_state$held[[name]]
    if (!(cell$call %in% calls)) {
      assign(name, c(calls, cell$call), envir = session_state$held)
    }
  }
  for (name in sets) {
    assign(name, cell$call, envir = session_state$made)
    session_drop(name, c("held", "reads", "unseen", "shares"))
    if (length(shared) > 0L && !session_plain(name)) {
      assign(name, setdiff(shared, name), envir = session_state$shares)
    }
    if (session_runs_code(session_value(name))) {
      # It reads what the statement that bound it names. Bound some other
      # way, that may be anything the call names.
      last <- which(cell$targets == name & cell$tops <= completed)
      inside <- if (length(last) > 0L) cell$written[[max(last)]] else cell$spelled
      assign(name, setdiff(inside, name), envir = session_state$reads)
      if (cell$unseen) {
        assign(name, TRUE, envir = session_state$unseen)
      }
    }
  }
  for (name in setdiff(cell$before, after)) {
    session_drop(name, c("made", "held", "reads", "unseen", "shares"))
  }
  list(
    call = cell$call,
    uses = utils::head(cell$uses, MAX_SESSION_NAMES),
    sets = I(utils::head(sets, MAX_SESSION_NAMES)),
    complete = !cell$unseen && !cell$partial &&
      length(cell$uses) <= MAX_SESSION_NAMES && length(sets) <= MAX_SESSION_NAMES
  )
}

# A cell whose code could not be read: it may have bound or read anything.
session_unread <- function() {
  session_state$cell <- list(
    call = paste0(session_state$boot, ":", session_state$count),
    before = session_names(),
    targets = character(),
    tops = integer(),
    written = list(),
    spelled = character(),
    held = character(),
    shared = character(),
    unseen = TRUE,
    partial = TRUE,
    uses = list()
  )
  invisible(NULL)
}

evaluate_cell <- function(code, source_name = NULL) {
  source_file <- if (!is.null(source_name)) {
    srcfilecopy(source_name, strsplit(code, "\n", fixed = TRUE)[[1L]])
  } else {
    NULL
  }
  expressions <- parse(text = code, srcfile = source_file, keep.source = TRUE)
  if (length(expressions) == 0L) {
    return(invisible(NULL))
  }
  suppressWarnings(suppressMessages(
    tryCatch(session_begin(expressions), error = function(condition) session_unread())
  ))

  for (index in seq_along(expressions)) {
    value <- withVisible(eval(expressions[[index]], envir = runtime_env))
    session_state$completed <- index
    if (index == length(expressions) && isTRUE(value$visible)) {
      print(value$value)
    }
  }
  invisible(NULL)
}

execute_cell <- function(code, source_name = NULL) {
  diagnostics <- character()
  error_text <- NULL
  started <- proc.time()
  session_state$count <- session_state$count + 1L
  session_state$completed <- 0L
  session_state$cell <- NULL

  output <- capture.output(
    tryCatch(
      withCallingHandlers(
        evaluate_cell(code, source_name),
        warning = function(condition) {
          diagnostics <<- c(
            diagnostics,
            paste0("Warning: ", conditionMessage(condition))
          )
          invokeRestart("muffleWarning")
        },
        message = function(condition) {
          diagnostics <<- c(diagnostics, conditionMessage(condition))
          invokeRestart("muffleMessage")
        }
      ),
      error = function(condition) {
        call <- conditionCall(condition)
        calls <- sys.calls()
        call_text <- if (is.null(call)) {
          ""
        } else {
          paste0("\nCall: ", paste(deparse(call), collapse = " "))
        }
        trace_text <- if (length(calls) == 0L) {
          ""
        } else {
          rendered <- vapply(
            calls,
            function(item) paste(deparse(item), collapse = " "),
            character(1)
          )
          paste0("\nTraceback:\n", paste(rendered, collapse = "\n"))
        }
        error_text <<- paste0(conditionMessage(condition), call_text, trace_text)
        invisible(NULL)
      }
    ),
    type = "output"
  )

  elapsed <- proc.time() - started
  list(
    stdout = truncate_text(output),
    stderr = truncate_text(diagnostics),
    error = error_text,
    plots = collect_plots(),
    # NULL, and left out of the result, when the code could not be read.
    session = suppressWarnings(tryCatch(
      session_finish(session_state$completed),
      error = function(condition) NULL
    )),
    usage = list(
      wall_s = unname(elapsed[["elapsed"]]),
      cpu_s = unname(elapsed[["user.self"]] + elapsed[["sys.self"]]),
      rss_kb = 0L
    )
  )
}

emit_frame(list(
  type = "ready",
  protocol = 1L,
  language = "r",
  pid = Sys.getpid(),
  version = paste(R.version$major, R.version$minor, sep = ".")
))

# The requests are served inside a function, so that what one of them holds
# (`code`, `result`, `frame`) is no variable of the global environment, where
# a script the user sources keeps its own.
serve_requests <- function() {
  repeat {
    line <- readLines(protocol_in, n = 1L, warn = FALSE)
    if (length(line) == 0L) {
      break
    }
    if (!nzchar(trimws(line))) {
      next
    }

    request <- tryCatch(
      jsonlite::fromJSON(line, simplifyVector = FALSE),
      error = function(condition) NULL
    )
    if (is.null(request)) {
      next
    }

    request_id <- if (is.character(request$id) && length(request$id) == 1L) {
      request$id
    } else {
      "unknown"
    }
    if (identical(request$type, "inspect")) {
      inspection <- inspect_runtime()
      emit_frame(list(
        type = "objects",
        id = request_id,
        objects = inspection$objects,
        totalCount = inspection$totalCount
      ))
      next
    }
    if (!identical(request$type, "execute")) {
      next
    }

    code <- if (is.character(request$code) && length(request$code) == 1L) {
      request$code
    } else {
      ""
    }
    required_objects <- if (is.null(request$required_objects)) {
      character()
    } else if (
      is.list(request$required_objects) &&
        all(vapply(
          request$required_objects,
          function(name) is.character(name) && length(name) == 1L && nzchar(name),
          logical(1)
        ))
    ) {
      unlist(request$required_objects, use.names = FALSE)
    } else {
      NULL
    }
    if (is.null(required_objects)) {
      emit_frame(list(
        type = "result",
        id = request_id,
        stdout = "",
        stderr = "",
        error = "required_objects must be an array of non-empty strings",
        interrupted = FALSE,
        usage = list(wall_s = 0, cpu_s = 0, rss_kb = 0)
      ))
      next
    }
    missing_objects <- required_objects[!vapply(
      required_objects,
      exists,
      logical(1),
      envir = runtime_env,
      inherits = FALSE
    )]
    if (length(missing_objects) > 0L) {
      emit_frame(list(
        type = "result",
        id = request_id,
        stdout = "",
        stderr = "",
        error = paste0(
          "required runtime objects are missing: ",
          paste(missing_objects, collapse = ", ")
        ),
        interrupted = FALSE,
        usage = list(wall_s = 0, cpu_s = 0, rss_kb = 0)
      ))
      next
    }
    source_name <- if (
      is.character(request$source_name) && length(request$source_name) == 1L &&
        nzchar(request$source_name)
    ) {
      request$source_name
    } else {
      NULL
    }
    result <- execute_cell(code, source_name)
    frame <- list(
      type = "result",
      id = request_id,
      stdout = result$stdout,
      stderr = result$stderr,
      error = result$error,
      interrupted = FALSE,
      usage = result$usage
    )
    if (length(result$plots) > 0L) {
      # I() keeps a single snapshot serialized as a JSON array, not a string.
      frame$plots <- I(result$plots)
    }
    # Assigning NULL leaves the field out.
    frame$environment <- runtime_environment()
    frame$session <- result$session
    emit_frame(frame)
  }
}

# Whatever the global environment holds now is the worker's, and no name of
# the session.
session_state$worker <- ls(globalenv(), all.names = TRUE)
serve_requests()
