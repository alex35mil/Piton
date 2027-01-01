// A compiled program that runs the script beside it: `<itself>.sh`, with its arguments. Tests put it where Piton takes only
// a compiled `git` or `gh`.
#include <limits.h>
#include <mach-o/dyld.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

int main(int count, char **given) {
    char named[PATH_MAX], file[PATH_MAX + 4];
    uint32_t size = sizeof named;
    if (_NSGetExecutablePath(named, &size) || !realpath(named, file)) return 127;
    strcat(file, ".sh");
    char **all = calloc(count + 2, sizeof *all);
    if (!all) return 127;
    all[0] = "/bin/sh";
    all[1] = file;
    for (int i = 1; i < count; i++) all[i + 1] = given[i];
    execv(all[0], all);
    return 127;
}
