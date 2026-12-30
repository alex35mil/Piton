// The Mac side of a session's Simulator: it owns the session's device set, and does what `simctl` can't: list what's on
// the screen and touch it. What Apple doesn't document is used only here (CoreSimulator, SimulatorKit, and
// AccessibilityPlatformTranslation, all reached through the Objective-C runtime, and libsandbox), in `guest.m`, and in
// `contain.m`.
//
// The touch messages follow simhost (MIT) and the element reader serve-sim (Apache-2.0) and idb (MIT): see NOTICES.md.
//
//   host <folder> <developer folder>
//
// The folder is the session's own; its device set is `devices` in it. What's beside the set is out of its apps' reach.
//
// One JSON request a line on stdin, one JSON answer a line on stdout: `{"id": 1, "op": "elements"}` gets
// `{"id": 1, "ok": {…}}` or `{"id": 1, "error": "…"}`. When stdin ends, however its owner ended, it shuts the set's devices
// down and deletes the folder. While it runs it holds the folder's lock; at its start it clears the ones a killed one left.

#import <AppKit/AppKit.h>
#import <ImageIO/ImageIO.h>
#import <dlfcn.h>
#import <objc/message.h>
#import <signal.h>
#import <sys/file.h>

#define SEND(type, ...) ((type(*)(id, SEL, ##__VA_ARGS__))objc_msgSend)

static NSString *const lockName = @"owner.lock";
static NSString *developerDir;

static NSError *problem(NSString *text) {
    return [NSError errorWithDomain:@"piton" code:1 userInfo:@{NSLocalizedDescriptionKey: text}];
}

static BOOL responds(id object, NSString *selector) { return [object respondsToSelector:NSSelectorFromString(selector)]; }

// MARK: Devices

/// The device set of the session's folder at `path`.
static id deviceSet(NSString *path, NSError **error) {
    dlopen("/Library/Developer/PrivateFrameworks/CoreSimulator.framework/CoreSimulator", RTLD_NOW);
    id contexts = NSClassFromString(@"SimServiceContext");
    if (!responds(contexts, @"sharedServiceContextForDeveloperDir:error:")) {
        *error = problem(@"CoreSimulator has no device sets as this Piton knows them");
        return nil;
    }
    id context = SEND(id, id, NSError **)(contexts, sel_registerName("sharedServiceContextForDeveloperDir:error:"), developerDir, error);
    if (!responds(context, @"deviceSetWithPath:error:")) return nil;
    return SEND(id, id, NSError **)(context, sel_registerName("deviceSetWithPath:error:"), [path stringByAppendingPathComponent:@"devices"], error);
}

/// Shuts down every device of the folder at `path` and deletes it.
static void clear(NSString *path) {
    NSError *error = nil;
    id set = deviceSet(path, &error);
    for (id device in [[set valueForKey:@"devices"] copy]) {
        if (responds(device, @"shutdownWithError:")) SEND(BOOL, NSError **)(device, sel_registerName("shutdownWithError:"), &error);
        if (responds(set, @"deleteDevice:error:")) SEND(BOOL, id, NSError **)(set, sel_registerName("deleteDevice:error:"), device, &error);
    }
    [NSFileManager.defaultManager removeItemAtPath:path error:nil];
}

/// Clears the folders beside `mine` that no running helper owns.
static void clearLeftovers(NSString *mine) {
    NSString *folder = mine.stringByDeletingLastPathComponent;
    for (NSString *name in [NSFileManager.defaultManager contentsOfDirectoryAtPath:folder error:nil]) {
        NSString *path = [folder stringByAppendingPathComponent:name];
        if ([path isEqual:mine]) continue;
        int lock = open([path stringByAppendingPathComponent:lockName].fileSystemRepresentation, O_RDWR | O_CLOEXEC);
        if (lock < 0) continue;
        if (flock(lock, LOCK_EX | LOCK_NB) == 0) clear(path);
        close(lock);
    }
}

// MARK: The session's sandbox

/// Whether this process may look up the service every Simulator call goes to.
static BOOL serviceOpen(void) {
    int (*check)(pid_t, const char *, int, ...) = dlsym(RTLD_DEFAULT, "sandbox_check");
    enum { GlobalName = 2 };
    return !check || check(getpid(), "mach-lookup", GlobalName, "com.apple.CoreSimulator.CoreSimulatorService") == 0;
}

/// Compiles a sandbox profile's source into the file `to`, which `contain.m` applies inside an app.
static NSString *compile(NSString *source, NSDictionary<NSString *, NSString *> *parameters, NSString *to) {
    struct Profile { char *builtin; const void *data; size_t size; };
    void *library = dlopen("/usr/lib/libsandbox.1.dylib", RTLD_NOW);
    void *(*create)(void) = dlsym(library, "sandbox_create_params");
    int (*set)(void *, const char *, const char *) = dlsym(library, "sandbox_set_param");
    struct Profile *(*compileString)(const char *, void *, char **) = dlsym(library, "sandbox_compile_string");
    if (!create || !set || !compileString) return @"this macOS compiles no sandbox profiles as this Piton knows them";
    void *values = create();
    for (NSString *name in parameters) set(values, name.UTF8String, parameters[name].UTF8String);
    char *why = NULL;
    struct Profile *profile = compileString(source.UTF8String, values, &why);
    if (!profile) return why ? @(why) : @"the profile doesn't compile";
    return [[NSData dataWithBytes:profile->data length:profile->size] writeToFile:to atomically:YES] ? nil : @"the profile can't be written";
}

// MARK: Elements

static id device;
static id translator;
static NSString *const token = @"piton";
static const int elementLimit = 600;

/// Answers the translator's questions by asking the device.
@interface Bridge : NSObject
@property dispatch_queue_t queue;
@end

@implementation Bridge
- (id)accessibilityTranslationDelegateBridgeCallbackWithToken:(NSString *)token {
    return [^id(id request) {
        dispatch_semaphore_t answered = dispatch_semaphore_create(0);
        __block id answer = nil;
        SEND(void, id, id, id)(device, sel_registerName("sendAccessibilityRequestAsync:completionQueue:completionHandler:"), request, self.queue, ^(id response) {
            answer = response;
            dispatch_semaphore_signal(answered);
        });
        dispatch_semaphore_wait(answered, dispatch_time(DISPATCH_TIME_NOW, 5 * NSEC_PER_SEC));
        return answer ?: SEND(id)(NSClassFromString(@"AXPTranslatorResponse"), sel_registerName("emptyResponse"));
    } copy];
}
- (NSRect)accessibilityTranslationConvertPlatformFrameToSystem:(NSRect)rect withToken:(NSString *)token { return rect; }
- (id)accessibilityTranslationRootParentWithToken:(NSString *)token { return nil; }
@end

static Bridge *bridge;

static NSString *openElements(void) {
    dlopen("/System/Library/PrivateFrameworks/AccessibilityPlatformTranslation.framework/AccessibilityPlatformTranslation", RTLD_NOW);
    id shared = SEND(id)(NSClassFromString(@"AXPTranslator"), sel_registerName("sharedInstance"));
    for (NSString *selector in @[@"frontmostApplicationWithDisplayId:bridgeDelegateToken:", @"objectAtPoint:displayId:bridgeDelegateToken:", @"macPlatformElementFromTranslation:", @"setBridgeTokenDelegate:"])
        if (!responds(shared, selector)) return [@"the accessibility translator has no " stringByAppendingString:selector];
    if (!responds(device, @"sendAccessibilityRequestAsync:completionQueue:completionHandler:")) return @"the device takes no accessibility requests";
    bridge = [Bridge new];
    bridge.queue = dispatch_queue_create("piton.elements", DISPATCH_QUEUE_SERIAL);
    [shared setValue:bridge forKey:@"bridgeTokenDelegate"];
    [shared setValue:@YES forKey:@"supportsDelegateTokens"];
    [shared setValue:@YES forKey:@"accessibilityEnabled"];
    translator = shared;
    return nil;
}

static id elementOf(id translation) {
    if (!translation) return nil;
    [translation setValue:token forKey:@"bridgeDelegateToken"];
    return SEND(id, id)(translator, sel_registerName("macPlatformElementFromTranslation:"), translation);
}

static NSString *text(id value) {
    if ([value isKindOfClass:NSAttributedString.class]) value = [value string];
    if ([value isKindOfClass:NSNumber.class]) value = [value stringValue];
    return [value isKindOfClass:NSString.class] && [value length] > 0 ? value : nil;
}

/// How a listed element's place counts when the rest of the screen is searched by points.
typedef NS_ENUM(int, Cover) {
    /// It holds others, which the tree may leave out: points in it are still tried.
    CoverNone,
    /// A wide control: points in it are tried only near something the tree left out.
    CoverSoft,
    CoverFull,
};

@interface Reading : NSObject
@property NSMutableArray<NSDictionary *> *elements;
@property NSMutableSet<NSString *> *places;
@property NSMutableArray<NSValue *> *full;
@property NSMutableArray<NSValue *> *soft;
@end
@implementation Reading
- (instancetype)init {
    self = [super init];
    _elements = [NSMutableArray new]; _places = [NSMutableSet new]; _full = [NSMutableArray new]; _soft = [NSMutableArray new];
    return self;
}
@end

static NSString *placeOf(NSRect frame) {
    return [NSString stringWithFormat:@"%ld,%ld,%ld,%ld", lround(frame.origin.x), lround(frame.origin.y), lround(frame.size.width), lround(frame.size.height)];
}

static BOOL within(NSArray<NSValue *> *rects, NSPoint point) {
    for (NSValue *rect in rects) if (NSPointInRect(point, rect.rectValue)) return YES;
    return NO;
}

/// Adds `element` and what's in it. The search by points finds the same ones again: `places` tells.
static void collect(id element, Reading *reading, int depth) {
    if (!element || depth > 80 || reading.elements.count >= elementLimit) return;
    id translation = [element valueForKey:@"translation"];
    [translation setValue:token forKey:@"bridgeDelegateToken"];
    NSRect frame = [element accessibilityFrame];
    NSString *role = [element accessibilityRole] ?: @"";
    if ([role hasPrefix:@"AX"]) role = [role substringFromIndex:2];
    NSMutableDictionary *entry = [@{
        @"role": role, @"frame": @[@(frame.origin.x), @(frame.origin.y), @(frame.size.width), @(frame.size.height)],
        @"pid": [translation valueForKey:@"pid"] ?: @0, @"enabled": @([element isAccessibilityEnabled]),
        @"selected": @([element isAccessibilitySelected]), @"focused": @([element isAccessibilityFocused]),
    } mutableCopy];
    entry[@"label"] = text([element accessibilityLabel]);
    entry[@"value"] = text([element accessibilityValue]);
    entry[@"identifier"] = text([element accessibilityIdentifier]);
    [reading.elements addObject:entry];
    [reading.places addObject:placeOf(frame)];
    NSArray *children = [element accessibilityChildren];
    for (id child in children) collect(child, reading, depth + 1);

    static NSSet *containers;
    if (!containers) containers = [NSSet setWithArray:@[@"", @"Application", @"Window", @"Group", @"ScrollArea", @"Table", @"Collection", @"Outline", @"List", @"WebArea", @"LayoutArea", @"SplitGroup", @"TabGroup", @"Toolbar", @"GenericElement", @"Unknown"]];
    Cover cover = CoverFull;
    if (children.count > 0) cover = CoverNone;
    else if (MAX(frame.size.width, frame.size.height) >= 250)
        cover = MIN(frame.size.width, frame.size.height) < 250 && ![containers containsObject:role] ? CoverSoft : CoverNone;
    switch (cover) {
        case CoverNone: break;
        case CoverSoft: [reading.soft addObject:[NSValue valueWithRect:frame]]; break;
        case CoverFull: [reading.full addObject:[NSValue valueWithRect:frame]]; break;
    }
}

/// Everything on the screen, with the app in front first. The tree leaves out what other processes draw and what some
/// containers hide (bars, the keyboard), so the rest of the screen is searched by points: all of the top and bottom, and
/// the rows beside anything found.
static NSDictionary *elements(void) {
    id app = elementOf(SEND(id, uint32_t, id)(translator, sel_registerName("frontmostApplicationWithDisplayId:bridgeDelegateToken:"), 0, token));
    if (!app) return nil;
    Reading *reading = [Reading new];
    collect(app, reading, 0);
    NSRect screen = [app accessibilityFrame];
    const double step = 32;
    int rows = MIN((int)(screen.size.height / step), 64), columns = MIN((int)(screen.size.width / step), 64);
    NSMutableIndexSet *forced = [NSMutableIndexSet new];
    for (int row = 0; row < rows; row++) {
        double y = (row + 0.5) * step;
        if (y < 60 || y > screen.size.height - 110) [forced addIndex:row];
    }
    NSMutableSet *tried = [NSMutableSet new], *hit = [NSMutableSet new];
    for (BOOL again = YES; again;) {
        again = NO;
        for (int row = 0; row < rows; row++) {
            for (int column = 0; column < columns && reading.elements.count < elementLimit; column++) {
                NSPoint point = NSMakePoint((column + 0.5) * step, (row + 0.5) * step);
                NSNumber *key = @(row * 64 + column);
                if ([tried containsObject:key] || within(reading.full, point)) continue;
                if (![forced containsIndex:row] && within(reading.soft, point)) continue;
                [tried addObject:key];
                id translation = SEND(id, CGPoint, uint32_t, id)(translator, sel_registerName("objectAtPoint:displayId:bridgeDelegateToken:"), point, 0, token);
                if (!translation || [hit containsObject:translation]) continue;
                [hit addObject:translation];
                id element = elementOf(translation);
                NSRect frame = element ? [element accessibilityFrame] : NSZeroRect;
                if (!element || [reading.places containsObject:placeOf(frame)]) continue;
                collect(element, reading, 1);
                NSRange beside = NSMakeRange(MAX(row - 1, 0), 3);
                if (![forced containsIndexesInRange:beside]) { [forced addIndexesInRange:beside]; again = YES; }
            }
        }
    }
    return @{@"screen": @{@"width": @(screen.size.width), @"height": @(screen.size.height)}, @"elements": reading.elements};
}

// MARK: Touch

typedef void *(*TouchMessage)(const CGPoint *first, const CGPoint *second, uint32_t target, int32_t type, CGSize size, uint32_t edge);
static TouchMessage touchMessage;
static id touchClient;

static NSString *openTouch(void) {
    for (NSString *place in @[@"../SharedFrameworks", @"Library/PrivateFrameworks"])
        dlopen([developerDir stringByAppendingFormat:@"/%@/SimulatorKit.framework/SimulatorKit", place].fileSystemRepresentation, RTLD_NOW);
    touchMessage = (TouchMessage)dlsym(RTLD_DEFAULT, "IndigoHIDMessageForMouseNSEvent");
    Class client = NSClassFromString(@"_TtC12SimulatorKit24SimDeviceLegacyHIDClient");
    if (!touchMessage || !client) return @"SimulatorKit has no touch messages as this Piton knows them";
    if (![client instancesRespondToSelector:sel_registerName("sendWithMessage:freeWhenDone:completionQueue:completion:")]) return @"SimulatorKit sends touches another way";
    NSError *error = nil;
    touchClient = SEND(id, id, NSError **)([client alloc], sel_registerName("initWithDevice:error:"), device, &error);
    return touchClient ? nil : [@"SimulatorKit gave no touch client: " stringByAppendingString:error.localizedDescription ?: @"no reason"];
}

/// One finger along `path`: `[x, y, milliseconds to wait after]`, x and y from 0 to 1.
static void touch(NSArray<NSArray<NSNumber *> *> *path) {
    // SimulatorKit's: the main screen, and a finger that's down (moving too) or up.
    enum { MainScreen = 0x32, Down = 1, Up = 2 };
    CGPoint point = CGPointZero;
    for (NSArray<NSNumber *> *place in path) {
        point = CGPointMake(place[0].doubleValue, place[1].doubleValue);
        SEND(void, void *, BOOL, id, id)(touchClient, sel_registerName("sendWithMessage:freeWhenDone:completionQueue:completion:"), touchMessage(&point, NULL, MainScreen, Down, CGSizeMake(1, 1), 0), YES, nil, nil);
        usleep((useconds_t)(place[2].doubleValue * 1000));
    }
    SEND(void, void *, BOOL, id, id)(touchClient, sel_registerName("sendWithMessage:freeWhenDone:completionQueue:completion:"), touchMessage(&point, NULL, MainScreen, Up, CGSizeMake(1, 1), 0), YES, nil, nil);
}

// MARK: Pictures

/// The picture at `path`, `width` pixels wide, leaving out the part above `top` (0 to 1).
static CGContextRef drawn(NSString *path, size_t width, double top) CF_RETURNS_RETAINED {
    CGImageSourceRef source = CGImageSourceCreateWithURL((__bridge CFURLRef)[NSURL fileURLWithPath:path], NULL);
    CGImageRef image = source ? CGImageSourceCreateImageAtIndex(source, 0, NULL) : NULL;
    if (source) CFRelease(source);
    if (!image) return NULL;
    double height = (double)width * CGImageGetHeight(image) / CGImageGetWidth(image);
    CGColorSpaceRef space = CGColorSpaceCreateWithName(kCGColorSpaceSRGB);
    CGContextRef context = CGBitmapContextCreate(NULL, width, (size_t)round(height * (1 - top)), 8, 0, space, (CGBitmapInfo)kCGImageAlphaNoneSkipLast);
    CGColorSpaceRelease(space);
    if (context) {
        CGContextSetInterpolationQuality(context, kCGInterpolationHigh);
        CGContextDrawImage(context, CGRectMake(0, 0, width, height), image);
    }
    CGImageRelease(image);
    return context;
}

static BOOL scale(NSString *from, NSString *to, size_t width) {
    CGContextRef context = drawn(from, width, 0);
    if (!context) return NO;
    CGImageRef image = CGBitmapContextCreateImage(context);
    CGImageDestinationRef file = CGImageDestinationCreateWithURL((__bridge CFURLRef)[NSURL fileURLWithPath:to], CFSTR("public.png"), 1, NULL);
    CGImageDestinationAddImage(file, image, NULL);
    BOOL written = CGImageDestinationFinalize(file);
    CFRelease(file); CGImageRelease(image); CGContextRelease(context);
    return written;
}

/// How many of a thousand pixels differ between two pictures of one size, below `top`.
static NSNumber *difference(NSString *a, NSString *b, double top) {
    CGContextRef first = drawn(a, 200, top), second = drawn(b, 200, top);
    NSNumber *result = nil;
    if (first && second) {
        size_t height = CGBitmapContextGetHeight(first), row = CGBitmapContextGetBytesPerRow(first);
        if (height != CGBitmapContextGetHeight(second)) result = @1000;
        else {
            const uint8_t *x = CGBitmapContextGetData(first), *y = CGBitmapContextGetData(second);
            long differ = 0;
            for (size_t line = 0; line < height; line++)
                for (size_t pixel = 0; pixel < 200; pixel++) {
                    const uint8_t *p = x + line * row + pixel * 4, *q = y + line * row + pixel * 4;
                    if (abs(p[0] - q[0]) + abs(p[1] - q[1]) + abs(p[2] - q[2]) > 24) differ++;
                }
            result = @(1000.0 * differ / (200.0 * height));
        }
    }
    if (first) CGContextRelease(first);
    if (second) CGContextRelease(second);
    return result;
}

// MARK: Requests

static id answer(NSDictionary *request, NSString *path, NSError **error) {
    NSString *op = request[@"op"];
    if ([op isEqual:@"attach"]) {
        for (id each in [deviceSet(path, error) valueForKey:@"devices"])
            if ([[[each valueForKey:@"UDID"] UUIDString] isEqual:request[@"udid"]]) device = each;
        if (!device) { *error = *error ?: problem(@"the Simulator isn't in its device set"); return nil; }
        // Each on its own: an Xcode update may break one and leave the other.
        return @{@"elements": openElements() ?: NSNull.null, @"touch": openTouch() ?: NSNull.null};
    }
    if ([op isEqual:@"compile"]) {
        NSString *why = compile(request[@"source"], request[@"parameters"], request[@"to"]);
        if (!why) return @{};
        *error = problem(why);
        return nil;
    }
    if ([op isEqual:@"elements"]) return @{@"front": elements() ?: NSNull.null};
    if ([op isEqual:@"touch"]) { touch(request[@"path"]); return @{}; }
    if ([op isEqual:@"scale"]) {
        if (scale(request[@"from"], request[@"to"], [request[@"width"] unsignedLongValue])) return @{};
        *error = problem(@"the screenshot can't be read");
        return nil;
    }
    if ([op isEqual:@"difference"]) {
        NSNumber *found = difference(request[@"a"], request[@"b"], [request[@"top"] doubleValue]);
        if (found) return @{@"perMille": found};
        *error = problem(@"the screenshots can't be read");
        return nil;
    }
    *error = problem([@"no such request: " stringByAppendingString:op ?: @"none"]);
    return nil;
}

static void reply(NSDictionary *line) {
    NSData *data = [NSJSONSerialization dataWithJSONObject:line options:0 error:nil];
    fwrite(data.bytes, 1, data.length, stdout);
    fputc('\n', stdout);
    fflush(stdout);
}

int main(int count, char **arguments) {
    @autoreleasepool {
        if (count != 3) return 2;
        // The session's processes are asked to end before they're killed: stdin has ended then too, and says enough.
        signal(SIGTERM, SIG_IGN);
        signal(SIGPIPE, SIG_IGN);
        NSString *path = @(arguments[1]);
        developerDir = @(arguments[2]);
        int lock = open([path stringByAppendingPathComponent:lockName].fileSystemRepresentation, O_RDWR | O_CREAT | O_EXLOCK | O_NONBLOCK | O_CLOEXEC, 0600);
        if (lock < 0) return 1;
        reply(@{@"service": serviceOpen() ? @"open" : @"closed"});
        dispatch_group_t clearing = dispatch_group_create();
        dispatch_group_async(clearing, dispatch_get_global_queue(QOS_CLASS_UTILITY, 0), ^{ clearLeftovers(path); });
        char *line = NULL; size_t capacity = 0; ssize_t length;
        while ((length = getline(&line, &capacity, stdin)) > 0) @autoreleasepool {
            NSDictionary *request = [NSJSONSerialization JSONObjectWithData:[NSData dataWithBytes:line length:length] options:0 error:nil];
            if (![request isKindOfClass:NSDictionary.class]) continue;
            NSError *error = nil;
            id result = nil;
            // The frameworks may raise where they used to answer.
            @try { result = answer(request, path, &error); } @catch (NSException *exception) { error = problem(exception.reason ?: exception.name); }
            reply(result ? @{@"id": request[@"id"] ?: @0, @"ok": result} : @{@"id": request[@"id"] ?: @0, @"error": error.localizedDescription ?: @"it gave no reason"});
        }
        clear(path);
        dispatch_group_wait(clearing, DISPATCH_TIME_FOREVER);
    }
    return 0;
}
