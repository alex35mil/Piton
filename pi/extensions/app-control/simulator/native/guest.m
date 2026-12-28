// The keyboard of a session's Simulator: runs inside it (`simctl spawn`) and types as a connected USB keyboard would, as iOS 27
// no longer takes the keyboard messages SimulatorKit sends. It follows simhost (MIT): see NOTICES.md. HIDVirtualEventService
// and the keyboard event are Apple's, undocumented.
//
// One command a line on stdin, each answered with `ok` or `error`; `ready` comes first. It leaves, and the keyboard with it,
// when stdin ends.
//   type <text>   printable ASCII, on a US layout
//   return        the return key
//   paste         ⌘V

#import <Foundation/Foundation.h>
#import <dlfcn.h>
#import <mach/mach_time.h>
#import <objc/message.h>

#define SEND(type, ...) ((type(*)(id, SEL, ##__VA_ARGS__))objc_msgSend)

typedef CFTypeRef (*KeyboardEvent)(CFAllocatorRef, uint64_t time, uint32_t page, uint32_t usage, Boolean down, uint32_t options);
static KeyboardEvent keyboardEvent;
static id keyboard;

/// Answers what the system asks about the keyboard.
@interface Description : NSObject
@end
@implementation Description
- (id)propertyForKey:(NSString *)key forService:(id)service {
    return @{
        @"PrimaryUsagePage": @1, @"PrimaryUsage": @6, @"DeviceUsagePairs": @[@{@"DeviceUsagePage": @1, @"DeviceUsage": @6}],
        @"VendorID": @0x05ac, @"ProductID": @0x0250, @"VersionNumber": @0, @"ReportInterval": @8000, @"CountryCode": @0,
        @"Transport": @"USB", @"Product": @"Piton keyboard", @"Manufacturer": @"Piton", @"Built-In": @NO,
    }[key];
}
- (BOOL)setProperty:(id)value forKey:(NSString *)key forService:(id)service { return YES; }
- (id)copyEventMatching:(id)matching forService:(id)service { return nil; }
- (BOOL)setOutputEvent:(id)event forService:(id)service { return YES; }
- (void)notification:(uint32_t)type withProperty:(id)property forService:(id)service {}
@end

static Description *description;

static BOOL connect(void) {
    dlopen("/System/Library/PrivateFrameworks/HID.framework/HID", RTLD_NOW);
    void *kit = dlopen("/System/Library/Frameworks/IOKit.framework/IOKit", RTLD_NOW);
    keyboardEvent = (KeyboardEvent)dlsym(kit, "IOHIDEventCreateKeyboardEvent");
    Class service = NSClassFromString(@"HIDVirtualEventService");
    if (!keyboardEvent || ![service instancesRespondToSelector:sel_registerName("dispatchEvent:")]) return NO;
    keyboard = [service new];
    description = [Description new];
    SEND(void, id)(keyboard, sel_registerName("setDelegate:"), description);
    SEND(void, id)(keyboard, sel_registerName("setDispatchQueue:"), dispatch_queue_create("piton.keyboard", DISPATCH_QUEUE_SERIAL));
    SEND(void)(keyboard, sel_registerName("activate"));
    return SEND(uint64_t)(keyboard, sel_registerName("serviceID")) != 0;
}

enum { Return = 0x28, LetterV = 0x19, Shift = 0xE1, Command = 0xE3 };

static BOOL key(uint32_t usage, BOOL down) {
    CFTypeRef event = keyboardEvent(NULL, mach_absolute_time(), 7, usage, down, 0);
    if (!event) return NO;
    BOOL sent = SEND(BOOL, id)(keyboard, sel_registerName("dispatchEvent:"), (__bridge id)event);
    CFRelease(event);
    return sent;
}

static BOOL press(uint32_t usage, uint32_t modifier) {
    BOOL sent = modifier == 0 || key(modifier, YES);
    sent = key(usage, YES) && sent;
    sent = key(usage, NO) && sent;
    sent = (modifier == 0 || key(modifier, NO)) && sent;
    // iOS takes keys at its own pace, and those it hasn't taken go with the keyboard.
    usleep(12000);
    return sent;
}

static BOOL typeText(const char *text) {
    // The keys from usage 0x04 on; \x01 where a key has no printable character.
    static const char plain[] = "abcdefghijklmnopqrstuvwxyz1234567890\x01\x01\x01\x01 -=[]\\\x01;'`,./";
    static const char shifted[] = "ABCDEFGHIJKLMNOPQRSTUVWXYZ!@#$%^&*()\x01\x01\x01\x01\x01_+{}|\x01:\"~<>?";
    for (const char *character = text; *character; character++) {
        const char *found = strchr(plain, *character), *upper = strchr(shifted, *character);
        if (*character == 1 || (!found && !upper)) return NO;
        if (!press(0x04 + (uint32_t)(found ? found - plain : upper - shifted), found ? 0 : Shift)) return NO;
    }
    return YES;
}

static void say(const char *line) { puts(line); fflush(stdout); }

int main(void) {
    @autoreleasepool {
        if (!connect()) { say("error"); return 1; }
        usleep(300000);  // Until the system has taken up the new keyboard.
        say("ready");
        char *line = NULL; size_t capacity = 0; ssize_t length;
        while ((length = getline(&line, &capacity, stdin)) > 0) {
            if (line[length - 1] == '\n') line[length - 1] = 0;
            BOOL done = strncmp(line, "type ", 5) == 0 ? typeText(line + 5) : strcmp(line, "return") == 0 ? press(Return, 0) : strcmp(line, "paste") == 0 ? press(LetterV, Command) : NO;
            say(done ? "ok" : "error");
        }
        usleep(400000);  // The last keys are taken before the keyboard goes.
        SEND(void)(keyboard, sel_registerName("cancel"));
    }
    return 0;
}
