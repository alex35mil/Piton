// Injected into the app as it starts (DYLD_INSERT_LIBRARIES), on macOS and in the iOS Simulator. It talks through files in
// $PITON_LIVE, each renamed into place (loader.rs):
//
//   app.json     it runs, as this process
//   <n>.bundle   a patch to load, n = 1, 2, ...; <n>.types names the types it changes, one a line
//   <n>.json     what became of the patch
//   quit         asks the app to quit
//   quitting     the app quits, asked by anyone
//
// Every private name of SwiftUI's is here and in graph.swift. One that's gone is said, never worked around: the reloader
// then builds.
#import <Foundation/Foundation.h>
#import <dlfcn.h>
#import <signal.h>
#import <unistd.h>

// AttributeGraph's and SwiftUI's, private. The shapes are OpenAttributeGraph's, checked by running them.
typedef uint32_t Attribute;
typedef struct { const void *const *type; const void *body; } AttributeInfo;
#define SWIFT __attribute__((swiftcall))
#define SELF __attribute__((swift_context))
typedef SWIFT void *(*Getter)(SELF void *host);
typedef SWIFT void (*Each)(Attribute, SELF const void *);
typedef SWIFT bool (*Visit)(Attribute, SELF const void *);

// graph.swift
extern int32_t piton_changed_type(const void *type);
extern const void *piton_value_type(void);
extern char *piton_redraw(const char *types);

static struct {
    AttributeInfo (*info)(Attribute);
    NSMutableData *found, *starts;
    NSMutableIndexSet *seen;
    int32_t *counts;
} walk;

static SWIFT void each(Attribute attribute, SELF const void *context) {
    [walk.starts appendBytes:&attribute length:sizeof attribute];
}

// Every attribute connected to the start is visited once; answering false goes on.
static SWIFT bool visit(Attribute attribute, SELF const void *context) {
    if ([walk.seen containsIndex:attribute]) return false;
    [walk.seen addIndex:attribute];
    AttributeInfo info = walk.info(attribute);
    int32_t type = info.type && *info.type ? piton_changed_type(*info.type) : -1;
    if (type >= 0) {
        walk.counts[type]++;
        [walk.found appendBytes:&attribute length:sizeof attribute];
    }
    return false;
}

/// The class of what a body last returned (DebugReplaceableView's one field is its storage, generic over the view).
static const void *returned(Attribute body) {
    if (walk.info(body).type[1] != piton_value_type()) return NULL;  // Its type is written out: it can't change.
    struct Value { const void *const *const *value; uint32_t flags; };
    struct Value (*get)(Attribute, uint32_t, const void *) = dlsym(RTLD_DEFAULT, "AGGraphGetValue");
    const void *const *const *value = get(body, 0, piton_value_type()).value;
    return value && *value ? **value : NULL;
}

/// Runs the bodies of the changed types again in one hosting view's graph, and adds how many of each to `counts`. False
/// when something private is missing.
bool piton_redraw_graph(void *viewGraph, int32_t *counts) {
    Getter root = (Getter)dlsym(RTLD_DEFAULT, "$s7SwiftUI9GraphHostC12rootSubgraphSo13AGSubgraphRefavg");
    void (*apply)(void *, uint32_t, Each, const void *) = dlsym(RTLD_DEFAULT, "AGSubgraphApply");
    void (*invalidate)(Attribute) = dlsym(RTLD_DEFAULT, "AGGraphInvalidateValue");
    SWIFT bool (*search)(Attribute, uint32_t, Visit, const void *) = dlsym(RTLD_DEFAULT, "AGGraphSearch");
    // All of it holds SwiftUI's update lock, through the host's UpdateGroup: GraphHost's first stored field.
    SWIFT void (*begin)(SELF void *) = dlsym(RTLD_DEFAULT, "$s7SwiftUI11UpdateGroupC5beginyyF");
    SWIFT void (*end)(SELF void *) = dlsym(RTLD_DEFAULT, "$s7SwiftUI11UpdateGroupC3endyyF");
    SWIFT void (*uninstantiate)(SELF void *) = dlsym(RTLD_DEFAULT, "$s7SwiftUI9GraphHostC13uninstantiateyyF");
    walk.info = dlsym(RTLD_DEFAULT, "AGGraphGetAttributeInfo");
    if (!root || !apply || !invalidate || !search || !begin || !end || !uninstantiate || !walk.info
        || !dlsym(RTLD_DEFAULT, "AGGraphGetValue"))
        return false;
    void *subgraph = root(viewGraph);
    if (!subgraph) return true;
    walk.found = [NSMutableData data];
    walk.starts = [NSMutableData data];
    walk.seen = [NSMutableIndexSet indexSet];
    walk.counts = counts;
    apply(subgraph, 0xff, each, NULL);  // Visits only attributes with a flag: enough to start from.
    const Attribute *starts = walk.starts.bytes;
    for (NSUInteger i = 0; i < walk.starts.length / sizeof(Attribute); i++)
        if (![walk.seen containsIndex:starts[i]]) search(starts[i], 3 /* inputs and outputs */, visit, NULL);
    CFRelease(subgraph);
    const Attribute *bodies = walk.found.bytes;
    NSUInteger count = walk.found.length / sizeof(Attribute);
    if (!count) return true;
    // SwiftUI crashes when a body on screen returns another type: its old child updates before what would replace it. So
    // each body runs here first, and when its type changed, this hosting view's graph is built again from its root view.
    void *group = ((void **)viewGraph)[2];
    begin(group);
    bool rebuild = false;
    for (NSUInteger i = 0; i < count; i++) {
        const void *before = returned(bodies[i]);
        invalidate(bodies[i]);
        if (returned(bodies[i]) != before) rebuild = true;
    }
    if (rebuild) uninstantiate(viewGraph);
    end(group);
    return true;
}

static NSString *live;

static NSString *file(NSString *name) { return [live stringByAppendingPathComponent:name]; }

static void say(NSString *name, NSDictionary *what) {
    [[NSJSONSerialization dataWithJSONObject:what options:0 error:nil] writeToFile:file(name) atomically:YES];
}

/// On `requests`, never the main thread: an app that hangs has to end too.
static void quit(void) {
    static bool asked;
    if (asked) return;
    asked = true;
    say(@"quitting", @{});
    // An app that shows a sheet, asks something first, or hangs ends all the same.
    dispatch_after(dispatch_time(DISPATCH_TIME_NOW, 2 * NSEC_PER_SEC), dispatch_get_global_queue(QOS_CLASS_USER_INITIATED, 0),
                   ^{ _exit(0); });
    dispatch_async(dispatch_get_main_queue(), ^{
        id app = [NSClassFromString(@"NSApplication") valueForKey:@"sharedApplication"];
        if (!app) _exit(0);
        [app performSelector:@selector(terminate:) withObject:nil];
    });
}

static void load(int patched) {
    NSString *(^part)(NSString *) = ^(NSString *kind) { return file([NSString stringWithFormat:@"%d.%@", patched, kind]); };
    if (!dlopen(part(@"bundle").fileSystemRepresentation, RTLD_NOW | RTLD_LOCAL)) {
        NSDictionary *failed = @{ @"kind" : @"failed", @"reason" : @(dlerror() ?: "it can't be loaded") };
        return say([NSString stringWithFormat:@"%d.json", patched], failed);
    }
    NSString *types = [NSString stringWithContentsOfFile:part(@"types") encoding:NSUTF8StringEncoding error:nil];
    char *said = piton_redraw((types ?: @"").UTF8String);
    [[NSData dataWithBytes:said length:strlen(said)] writeToFile:part(@"json") atomically:YES];
    free(said);
}

/// On `requests`: does what the files ask, each once.
static void look(void) {
    static int next = 1;
    if (!access(file(@"quit").fileSystemRepresentation, F_OK)) return quit();
    while (!access(file([NSString stringWithFormat:@"%d.bundle", next]).fileSystemRepresentation, R_OK)) {
        int patched = next++;
        dispatch_async(dispatch_get_main_queue(), ^{ load(patched); });
    }
}

__attribute__((constructor)) static void start(void) {
    const char *folder = getenv("PITON_LIVE");
    if (!folder) return;
    live = @(folder);
    pid_t reloader = atoi(getenv("PITON_RELOADER") ?: "0");
    // Only this process: a program the app starts would load this too.
    unsetenv("DYLD_INSERT_LIBRARIES");
    unsetenv("PITON_LIVE");
    unsetenv("PITON_RELOADER");
    // Otherwise macOS may end the app without telling it, which looks like a crash.
    #if TARGET_OS_OSX
        [NSProcessInfo.processInfo disableSuddenTermination];
        [NSProcessInfo.processInfo disableAutomaticTermination:@"Piton follows its changes"];
    #endif
    [NSNotificationCenter.defaultCenter addObserverForName:@"NSApplicationWillTerminateNotification"
                                                    object:nil
                                                     queue:nil
                                                usingBlock:^(NSNotification *n) { say(@"quitting", @{}); }];
    static dispatch_source_t changes, gone;
    dispatch_queue_t requests = dispatch_queue_create("piton.requests", DISPATCH_QUEUE_SERIAL);
    int directory = open(folder, O_EVTONLY);
    changes = dispatch_source_create(DISPATCH_SOURCE_TYPE_VNODE, directory, DISPATCH_VNODE_WRITE, requests);
    dispatch_source_set_event_handler(changes, ^{ look(); });
    dispatch_resume(changes);
    // The app doesn't outlive the run, however the reloader ended.
    if (reloader > 0) {
        gone = dispatch_source_create(DISPATCH_SOURCE_TYPE_PROC, reloader, DISPATCH_PROC_EXIT, requests);
        dispatch_source_set_event_handler(gone, ^{ quit(); });
        dispatch_resume(gone);
    }
    say(@"app.json", @{ @"pid" : @(getpid()) });
}
