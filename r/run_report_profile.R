# Says which R a Wisp Run really started, and with which packages loaded.
#
# A Run's command is free text, so which R it starts cannot be told from
# outside. The job's R_PROFILE_USER names this file: every R of the job reads
# it at startup, unless it was started with --vanilla or --no-init-file. It
# first does what R would have done without it, then leaves a small report in
# WISP_RUN_REPORT_DIR when the session ends, naming the packages that were
# loaded by then.
#
# It must never break the job: a failure to report is silent, and nothing of
# the environment variables is written down.
local({
  # The profile R would have read: the one named before Wisp set its own,
  # else .Rprofile here, else the one in the home folder.
  named <- Sys.getenv("WISP_R_PROFILE_USER", unset = "")
  profile <- if (nzchar(named)) {
    path.expand(named)
  } else if (file.exists(".Rprofile")) {
    ".Rprofile"
  } else {
    path.expand("~/.Rprofile")
  }
  if (file.exists(profile) && !dir.exists(profile)) {
    # R goes on after an error in a profile, and says so.
    try(source(profile, local = globalenv(), echo = FALSE))
  }

  folder <- Sys.getenv("WISP_RUN_REPORT_DIR", unset = "")
  if (!nzchar(folder) || !dir.exists(folder)) {
    return(invisible(NULL))
  }
  report <- function(environment) {
    tryCatch(
      {
        clean <- function(value) gsub("[\t\r\n]", " ", as.character(value))
        loaded <- sort(loadedNamespaces(), method = "radix")
        lines <- c(
          "wisp-interpreter-report\t1",
          "language\tr",
          paste0("version\t", clean(R.version$major), ".", clean(R.version$minor)),
          paste0("platform\t", clean(R.version$platform)),
          paste0("executable\t", clean(file.path(R.home("bin"), "R"))),
          vapply(
            loaded,
            function(name) {
              paste0(
                "package\t", clean(name), "\t",
                clean(getNamespaceVersion(name)[[1L]])
              )
            },
            character(1L)
          )
        )
        partial <- file.path(folder, paste0("r-", Sys.getpid(), ".tmp"))
        writeLines(lines, partial, sep = "\n", useBytes = TRUE)
        # Sessions that loaded the same packages share one report.
        target <- file.path(
          folder, paste0("r-", unname(tools::md5sum(partial)), ".report")
        )
        if (file.exists(target)) {
          unlink(partial)
        } else if (length(list.files(folder, pattern = "\\.report$")) >= 16L) {
          # More different sessions than are kept: the job counts as not
          # fully reported.
          unlink(partial)
          file.create(file.path(folder, "overflow"))
        } else {
          file.rename(partial, target)
        }
      },
      error = function(condition) NULL
    )
  }
  # The global environment lives as long as the session, so this runs at its
  # end and not at some collection before.
  reg.finalizer(globalenv(), report, onexit = TRUE)
  invisible(NULL)
})
