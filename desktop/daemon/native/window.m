#import <CoreGraphics/CoreGraphics.h>
#import <Foundation/Foundation.h>

// Count a visible, normal window owned by the exact launched process.
bool vanta_window_ready(uint32_t pid) {
    @autoreleasepool {
        NSArray *windows = CFBridgingRelease(CGWindowListCopyWindowInfo(
            kCGWindowListOptionOnScreenOnly | kCGWindowListExcludeDesktopElements, kCGNullWindowID));
        for (NSDictionary *window in windows) {
            if ([window[(__bridge NSString *)kCGWindowOwnerPID] unsignedIntValue] == pid &&
                [window[(__bridge NSString *)kCGWindowLayer] intValue] == 0) {
                return true;
            }
        }
        return false;
    }
}
