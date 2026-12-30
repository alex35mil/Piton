// Contains a Simulator's app: macOS starts it outside the session's sandbox, with the user's own access. This library is
// loaded into every app the Simulator starts (`DYLD_INSERT_LIBRARIES`), and applies the sandbox profile beside it
// (`app.profile`, compiled by `host.m`) before any of the app's code runs. An app that can't be contained doesn't start.
// The call that applies a profile is Apple's, undocumented.

#import <Foundation/Foundation.h>
#import <dlfcn.h>
#import <sys/stat.h>

extern int __mac_syscall(const char *policy, int call, void *arguments);

static void refuse(const char *why) {
    fprintf(stderr, "piton: this app can't be contained, so it isn't started: %s (%s)\n", why, strerror(errno));
    _exit(78);
}

__attribute__((constructor)) static void contain(void) {
    Dl_info library;
    char path[PATH_MAX];
    if (!dladdr((void *)contain, &library)) refuse("no library");
    strlcpy(path, library.dli_fname, sizeof path);
    char *name = strrchr(path, '/');
    if (!name) refuse("no folder");
    strlcpy(name, "/app.profile", sizeof path - (size_t)(name - path));

    int file = open(path, O_RDONLY | O_CLOEXEC);
    struct stat facts;
    if (file < 0 || fstat(file, &facts) != 0) refuse("no profile");
    void *profile = malloc((size_t)facts.st_size);
    if (!profile || read(file, profile, (size_t)facts.st_size) != facts.st_size) refuse("no profile");
    close(file);

    struct { const void *profile; size_t size; const char *container; size_t containerLength; } arguments = {profile, (size_t)facts.st_size, NULL, 0};
    enum { SetProfile = 0 };
    if (__mac_syscall("Sandbox", SetProfile, &arguments) != 0) refuse("the profile was refused");
    free(profile);
    // The app sees its environment as it would without Piton.
    unsetenv("DYLD_INSERT_LIBRARIES");
}
