// Prototype B (throwaway): does FSEvents (per-file events) report a pure read?
// Build: cc -O2 -o fsevents_probe fsevents_probe.c -framework CoreServices
// Run:   fsevents_probe DIR SECONDS   (prints one line per event: flags path)
#include <CoreServices/CoreServices.h>
#include <stdio.h>
static void cb(ConstFSEventStreamRef s, void *info, size_t n, void *paths,
               const FSEventStreamEventFlags flags[], const FSEventStreamEventId ids[]) {
  char **p = paths;
  for (size_t i = 0; i < n; i++) {
    printf("0x%08x", flags[i]);
    if (flags[i] & kFSEventStreamEventFlagItemCreated) printf(" created");
    if (flags[i] & kFSEventStreamEventFlagItemModified) printf(" modified");
    if (flags[i] & kFSEventStreamEventFlagItemInodeMetaMod) printf(" inode-meta");
    if (flags[i] & kFSEventStreamEventFlagItemXattrMod) printf(" xattr");
    if (flags[i] & kFSEventStreamEventFlagItemRemoved) printf(" removed");
    printf(" %s\n", p[i]);
  }
  fflush(stdout);
}
int main(int argc, char **argv) {
  CFStringRef d = CFStringCreateWithCString(NULL, argv[1], kCFStringEncodingUTF8);
  CFArrayRef arr = CFArrayCreate(NULL, (const void **)&d, 1, &kCFTypeArrayCallBacks);
  FSEventStreamRef s = FSEventStreamCreate(NULL, cb, NULL, arr, kFSEventStreamEventIdSinceNow, 0.05,
      kFSEventStreamCreateFlagFileEvents | kFSEventStreamCreateFlagNoDefer);
  dispatch_queue_t q = dispatch_queue_create("p", NULL);
  FSEventStreamSetDispatchQueue(s, q);
  FSEventStreamStart(s);
  sleep(atoi(argv[2]));
  return 0;
}
