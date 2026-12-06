// Tiny C reader used to test whether the DYLD shim survives code-signing flags.
#include <fcntl.h>
#include <unistd.h>
int main(int argc, char **argv) {
  char buf[64];
  int fd = open(argv[1], O_RDONLY);
  if (fd < 0) return 1;
  read(fd, buf, sizeof buf);
  close(fd);
  return 0;
}
