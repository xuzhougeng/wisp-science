// Prototype B (throwaway): DYLD_INSERT_LIBRARIES interposer that logs file
// opens made by any non-SIP image in the process, including C/C++ libraries
// that never touch Python's `open` (HDF5, htslib, Arrow C++...).
//
// Build:  cc -dynamiclib -O2 -o openlog.dylib openlog.c
// Use:    OPENLOG_PATH=/abs/log.tsv DYLD_INSERT_LIBRARIES=/abs/openlog.dylib cmd
// Log:    one line per call: pid \t ppid \t func \t flags \t path
//
// The real P1 build would report through the kernel protocol instead of a file
// and filter to the project + declared roots; this only measures coverage.
#include <dlfcn.h>
#include <fcntl.h>
#include <stdarg.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <unistd.h>

#define DYLD_INTERPOSE(_replacement, _replacee)                                \
  __attribute__((used)) static struct {                                        \
    const void *replacement;                                                   \
    const void *replacee;                                                      \
  } _interpose_##_replacee __attribute__((section("__DATA,__interpose"))) = {  \
      (const void *)(unsigned long)&_replacement,                              \
      (const void *)(unsigned long)&_replacee};

static int log_fd = -2;

static void log_open(const char *func, int flags, const char *path) {
  if (log_fd == -2) {
    const char *p = getenv("OPENLOG_PATH");
    // Calls from inside this image are not interposed, so this is the real open.
    log_fd = p ? open(p, O_WRONLY | O_APPEND | O_CREAT | O_CLOEXEC, 0644) : -1;
  }
  if (log_fd < 0 || path == NULL) return;
  char buf[4096];
  int n = snprintf(buf, sizeof buf, "%d\t%d\t%s\t%d\t%s\n", getpid(), getppid(),
                   func, flags, path);
  if (n > 0) write(log_fd, buf, n < (int)sizeof buf ? n : (int)sizeof buf - 1);
}

int my_open(const char *path, int flags, ...) {
  mode_t mode = 0;
  if (flags & O_CREAT) {
    va_list ap;
    va_start(ap, flags);
    mode = (mode_t)va_arg(ap, int);
    va_end(ap);
  }
  log_open("open", flags, path);
  return open(path, flags, mode);
}
DYLD_INTERPOSE(my_open, open)

int my_openat(int dirfd, const char *path, int flags, ...) {
  mode_t mode = 0;
  if (flags & O_CREAT) {
    va_list ap;
    va_start(ap, flags);
    mode = (mode_t)va_arg(ap, int);
    va_end(ap);
  }
  log_open("openat", flags, path);
  return openat(dirfd, path, flags, mode);
}
DYLD_INTERPOSE(my_openat, openat)

FILE *my_fopen(const char *path, const char *mode) {
  log_open("fopen", (mode && strchr(mode, 'r') && !strchr(mode, '+')) ? 0 : 1, path);
  return fopen(path, mode);
}
DYLD_INTERPOSE(my_fopen, fopen)

// Cancellation-free variants used inside libSystem by some callers.
extern int open_nocancel(const char *, int, ...) __asm("_open$NOCANCEL");
int my_open_nocancel(const char *path, int flags, ...) {
  mode_t mode = 0;
  if (flags & O_CREAT) {
    va_list ap;
    va_start(ap, flags);
    mode = (mode_t)va_arg(ap, int);
    va_end(ap);
  }
  log_open("open$NOCANCEL", flags, path);
  return open_nocancel(path, flags, mode);
}
DYLD_INTERPOSE(my_open_nocancel, open_nocancel)
