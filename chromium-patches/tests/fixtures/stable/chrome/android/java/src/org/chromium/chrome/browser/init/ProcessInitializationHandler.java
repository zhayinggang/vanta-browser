import org.chromium.chrome.browser.app.flags.ChromeCachedFlags;
import org.chromium.chrome.browser.app.usb.UsbNotificationService;
import org.chromium.chrome.browser.backup.ChromeBackupAgentImpl;
import org.chromium.chrome.browser.bluetooth.BluetoothNotificationManager;
import org.chromium.chrome.browser.bookmarks.BookmarkModel;
import org.chromium.chrome.browser.bookmarkswidget.BookmarkWidgetProvider;

        // initialized early so that ApplicationLifetime.terminate() can restart the process
        // if a locale change occurs before post-native initialization.
        ChromeLifetimeController.initialize();
        ApplicationStatus.registerStateListenerForAllActivities(
                (_, newState) -> {
                    if (newState == ActivityState.CREATED || newState == ActivityState.DESTROYED) {
