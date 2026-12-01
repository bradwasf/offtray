//! The one FFI module of the desktop app.
//!
//! Why `unsafe` is needed: these are public Apple APIs that Tauri 2 does not
//! wrap (content rule lists, `NSEvent` monitors, `UNUserNotificationCenter`,
//! `SMAppService`, `NSSavePanel`, quarantine properties). The `objc2`
//! bindings mark most of them `unsafe` because the generator cannot prove
//! their contracts. Review notes for every block:
//!
//! - Main thread: every function that touches AppKit/WebKit obtains a
//!   `MainThreadMarker` first and returns early (or fails) when called off
//!   the main thread, so no `AppKit` object is used from another thread.
//! - Pointers: the only raw pointer accepted is the `WKWebView` handle
//!   Tauri hands out through `Webview::with_webview` (documented as the
//!   `WKWebView`); it is retained before use and never stored raw.
//! - Blocks: completion blocks are `RcBlock`s that own everything they
//!   capture; nil objects passed to them are checked before use.
//! - No method is called with arguments outside its documented domain
//!   (non-nil strings, valid enum masks).

use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::ptr::NonNull;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Bool};
use objc2::{AnyThread as _, MainThreadMarker};
use objc2_app_kit::{
    NSAlert, NSApplication, NSBitmapImageFileType, NSBitmapImageRep, NSEvent, NSEventMask, NSImage,
    NSModalResponseOK, NSSavePanel, NSWorkspace,
};
use objc2_foundation::{
    NSBundle, NSDictionary, NSError, NSString, NSURL, NSURLQuarantinePropertiesKey,
};
use objc2_service_management::{SMAppService, SMAppServiceStatus};
use objc2_user_notifications::{
    UNAuthorizationOptions, UNMutableNotificationContent, UNNotificationRequest,
    UNUserNotificationCenter,
};
use objc2_web_kit::{WKContentRuleList, WKContentRuleListStore, WKContentWorld, WKWebView};

// ------------------------------------------------------------ input monitor

fn epoch() -> Instant {
    static EPOCH: OnceLock<Instant> = OnceLock::new();
    *EPOCH.get_or_init(Instant::now)
}

/// Milliseconds since `epoch()` + 1 of the last real input; 0 = none.
static LAST_INPUT: AtomicU64 = AtomicU64::new(0);
static MONITOR_INSTALLED: AtomicBool = AtomicBool::new(false);

/// Installs (once) a local event monitor for key and mouse-button presses
/// in this app. Synthetic DOM events (`element.click()`) never reach it.
pub fn install_input_monitor() -> bool {
    if MainThreadMarker::new().is_none() {
        return false;
    }
    if MONITOR_INSTALLED.swap(true, Ordering::SeqCst) {
        return true;
    }
    let _ = epoch();
    let block = RcBlock::new(|event: NonNull<NSEvent>| -> *mut NSEvent {
        let ms = u64::try_from(epoch().elapsed().as_millis()).unwrap_or(u64::MAX - 1);
        LAST_INPUT.store(ms.saturating_add(1), Ordering::Relaxed);
        event.as_ptr()
    });
    let mask = NSEventMask::KeyDown
        | NSEventMask::LeftMouseDown
        | NSEventMask::RightMouseDown
        | NSEventMask::OtherMouseDown;
    // SAFETY: main thread (checked above); the block returns the event
    // unchanged as the API requires. The monitor lives for the process.
    let monitor = unsafe { NSEvent::addLocalMonitorForEventsMatchingMask_handler(mask, &block) };
    std::mem::forget(monitor);
    true
}

/// When the last real key or mouse press happened, if any.
pub fn last_user_input() -> Option<Instant> {
    match LAST_INPUT.load(Ordering::Relaxed) {
        0 => None,
        ms => Some(epoch() + Duration::from_millis(ms - 1)),
    }
}

// ------------------------------------------------------------ content rules

/// Compiles `json` as a content rule list named `identifier` and makes it
/// the only list on the webview. `done` runs on the main thread when the
/// list is active (or failed). `webview` must be the `WKWebView` pointer
/// from `tauri::webview::PlatformWebview::inner()`.
pub fn apply_content_rules(
    webview: *mut c_void,
    identifier: &str,
    json: &str,
    done: impl Fn(Result<(), String>) + 'static,
) {
    let Some(mtm) = MainThreadMarker::new() else {
        done(Err("not on the main thread".into()));
        return;
    };
    let Some(webview) = retain_webview(webview) else {
        done(Err("no webview".into()));
        return;
    };
    // SAFETY: main thread; defaultStore has no other preconditions.
    let Some(store) = (unsafe { WKContentRuleListStore::defaultStore(mtm) }) else {
        done(Err("no content rule list store".into()));
        return;
    };
    let block = RcBlock::new(move |list: *mut WKContentRuleList, error: *mut NSError| {
        // SAFETY: WebKit calls this on the main thread with either a list
        // or an error; both are checked for nil before use.
        unsafe {
            if let Some(list) = list.as_ref() {
                let controller = webview.configuration().userContentController();
                controller.removeAllContentRuleLists();
                controller.addContentRuleList(list);
                done(Ok(()));
            } else {
                let message = error.as_ref().map_or_else(
                    || "unknown error".to_owned(),
                    |e| e.localizedDescription().to_string(),
                );
                done(Err(message));
            }
        }
    });
    // SAFETY: main thread; identifier and JSON are non-nil strings.
    unsafe {
        store.compileContentRuleListForIdentifier_encodedContentRuleList_completionHandler(
            Some(&NSString::from_str(identifier)),
            Some(&NSString::from_str(json)),
            Some(&block),
        );
    }
}

// ------------------------------------------- automated checks (smoke test)

/// Retains the `WKWebView` behind Tauri's `PlatformWebview::inner()`.
fn retain_webview(webview: *mut c_void) -> Option<Retained<WKWebView>> {
    let ptr = NonNull::new(webview.cast::<WKWebView>())?;
    // SAFETY: `ptr` is the live WKWebView Tauri passed to `with_webview` on
    // the main thread (callers check); retaining keeps it alive.
    unsafe { Retained::retain(ptr.as_ptr()) }
}

/// Runs `body` as the body of an async JavaScript function in the **main
/// frame** and the **page's** content world, and hands its result to
/// `done`. The script must return a string (the automated checks return
/// `JSON.stringify(...)`); `undefined`/`null` arrive as `"null"`. Used only
/// by the app's own automated checks (`--smoke-test`, `--self-check`) with
/// scripts compiled into the app; never with page-supplied text.
pub fn call_async_js(
    webview: *mut c_void,
    body: &str,
    done: impl Fn(Result<String, String>) + 'static,
) {
    let Some(mtm) = MainThreadMarker::new() else {
        done(Err("not on the main thread".into()));
        return;
    };
    let Some(webview) = retain_webview(webview) else {
        done(Err("no webview".into()));
        return;
    };
    let block = RcBlock::new(move |result: *mut AnyObject, error: *mut NSError| {
        // SAFETY: WebKit calls this on the main thread with a result object
        // or an error (either may be nil); both are checked before use.
        let (result, error) = unsafe { (result.as_ref(), error.as_ref()) };
        if let Some(e) = error {
            done(Err(e.localizedDescription().to_string()));
            return;
        }
        match result {
            None => done(Ok("null".into())),
            Some(obj) => match obj.downcast_ref::<NSString>() {
                Some(s) => done(Ok(s.to_string())),
                None => done(Err("the script did not return a string".into())),
            },
        }
    });
    // SAFETY: main thread; a non-nil function body, no arguments, the main
    // frame (nil) and the page content world, as documented.
    unsafe {
        let world = WKContentWorld::pageWorld(mtm);
        webview.callAsyncJavaScript_arguments_inFrame_inContentWorld_completionHandler(
            &NSString::from_str(body),
            None,
            None,
            &world,
            Some(&block),
        );
    }
}

/// A PNG of what the webview currently shows (`takeSnapshot`), for the
/// automated checks' screenshots. No screen-recording permission involved:
/// `WebKit` renders its own content.
pub fn snapshot_png(webview: *mut c_void, done: impl Fn(Result<Vec<u8>, String>) + 'static) {
    if MainThreadMarker::new().is_none() {
        done(Err("not on the main thread".into()));
        return;
    }
    let Some(webview) = retain_webview(webview) else {
        done(Err("no webview".into()));
        return;
    };
    let block = RcBlock::new(move |image: *mut NSImage, error: *mut NSError| {
        // SAFETY: main thread; image and error are checked for nil.
        let (image, error) = unsafe { (image.as_ref(), error.as_ref()) };
        let Some(image) = image else {
            done(Err(error.map_or_else(
                || "no image".to_owned(),
                |e| e.localizedDescription().to_string(),
            )));
            return;
        };
        let Some(tiff) = image.TIFFRepresentation() else {
            done(Err("no TIFF representation".into()));
            return;
        };
        let Some(rep) = NSBitmapImageRep::initWithData(NSBitmapImageRep::alloc(), &tiff) else {
            done(Err("no bitmap".into()));
            return;
        };
        let properties = NSDictionary::new();
        // SAFETY: an empty properties dictionary is valid for PNG.
        let png = unsafe {
            rep.representationUsingType_properties(NSBitmapImageFileType::PNG, &properties)
        };
        match png {
            Some(data) => done(Ok(data.to_vec())),
            None => done(Err("PNG encoding failed".into())),
        }
    });
    // SAFETY: main thread; nil configuration means the visible bounds.
    unsafe {
        webview.takeSnapshotWithConfiguration_completionHandler(None, &block);
    }
}

// ------------------------------------------------------------ notifications

/// Notifications need a real app bundle (`UNUserNotificationCenter` raises
/// an exception for an unbundled binary such as `cargo run`).
pub fn notifications_available() -> bool {
    let bundle = NSBundle::mainBundle();
    bundle.bundleIdentifier().is_some()
        && Path::new(&bundle.bundlePath().to_string())
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("app"))
}

/// Shows a notification. The permission prompt appears the first time only
/// (the system remembers the answer); nothing is shown if it was denied.
pub fn notify(title: &str, body: &str) {
    if !notifications_available() {
        return;
    }
    let title = title.to_owned();
    let body = body.to_owned();
    let center = UNUserNotificationCenter::currentNotificationCenter();
    let post_center = center.clone();
    let block = RcBlock::new(move |granted: Bool, _error: *mut NSError| {
        if !granted.as_bool() {
            return;
        }
        let content = UNMutableNotificationContent::new();
        content.setTitle(&NSString::from_str(&title));
        content.setBody(&NSString::from_str(&body));
        let id = NSString::from_str(&format!(
            "offtray-{}",
            LAST_INPUT.load(Ordering::Relaxed) ^ u64::from(std::process::id()) ^ nanos()
        ));
        let request =
            UNNotificationRequest::requestWithIdentifier_content_trigger(&id, &content, None);
        post_center.addNotificationRequest_withCompletionHandler(&request, None);
    });
    center.requestAuthorizationWithOptions_completionHandler(
        UNAuthorizationOptions::Alert | UNAuthorizationOptions::Sound,
        &block,
    );
}

fn nanos() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| u64::from(d.subsec_nanos()))
}

// ---------------------------------------------------------- launch at login

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoginItemStatus {
    NotRegistered,
    Enabled,
    /// Registered, but the owner must allow it in System Settings.
    RequiresApproval,
    /// Not available (for example an app not in /Applications or unsigned).
    NotFound,
}

/// The status of `SMAppService.mainApp`. Read-only.
pub fn login_item_status() -> LoginItemStatus {
    // SAFETY: class method without preconditions; status is a plain read.
    let status = unsafe { SMAppService::mainAppService().status() };
    match status {
        SMAppServiceStatus::Enabled => LoginItemStatus::Enabled,
        SMAppServiceStatus::RequiresApproval => LoginItemStatus::RequiresApproval,
        SMAppServiceStatus::NotFound => LoginItemStatus::NotFound,
        _ => LoginItemStatus::NotRegistered,
    }
}

/// Registers or unregisters the app as a login item. Only ever called from
/// an explicit owner action (never by tests).
pub fn set_login_item(enabled: bool) -> Result<(), String> {
    // SAFETY: documented API without preconditions beyond a valid service.
    let service = unsafe { SMAppService::mainAppService() };
    let result = if enabled {
        // SAFETY: as above.
        unsafe { service.registerAndReturnError() }
    } else {
        // SAFETY: as above.
        unsafe { service.unregisterAndReturnError() }
    };
    result.map_err(|e| e.localizedDescription().to_string())
}

// --------------------------------------------------------------- open, save

/// Opens an already validated `http(s)`/`mailto` URL in the default app.
pub fn open_url(url: &str) -> bool {
    let Some(ns_url) = NSURL::URLWithString(&NSString::from_str(url)) else {
        return false;
    };
    NSWorkspace::sharedWorkspace().openURL(&ns_url)
}

/// Shows a modal save panel (main thread only) and returns the chosen path.
pub fn choose_save_path(default_name: &str) -> Option<PathBuf> {
    let mtm = MainThreadMarker::new()?;
    let panel = NSSavePanel::savePanel(mtm);
    panel.setNameFieldStringValue(&NSString::from_str(default_name));
    panel.setCanCreateDirectories(true);
    if panel.runModal() != NSModalResponseOK {
        return None;
    }
    let url = panel.URL()?;
    url.path().map(|p| PathBuf::from(p.to_string()))
}

/// Marks `path` as downloaded by `agent` (the quarantine attribute that
/// Gatekeeper checks), through `NSURLQuarantinePropertiesKey`. The source
/// URL is deliberately not recorded.
pub fn quarantine(path: &Path, agent: &str) -> Result<(), String> {
    let ns_path = NSString::from_str(&path.to_string_lossy());
    let url = NSURL::fileURLWithPath(&ns_path);
    // kLSQuarantineAgentNameKey / kLSQuarantineTypeKey / kLSQuarantineTypeWebDownload
    let keys = [
        &*NSString::from_str("LSQuarantineAgentName"),
        &*NSString::from_str("LSQuarantineType"),
    ];
    let agent = NSString::from_str(agent);
    let kind = NSString::from_str("LSQuarantineTypeWebDownload");
    let values: [&AnyObject; 2] = [agent.as_ref(), kind.as_ref()];
    let properties = NSDictionary::<NSString, AnyObject>::from_slices(&keys, &values);
    // SAFETY: a file URL, a dictionary of the documented quarantine keys,
    // and the documented resource key.
    unsafe {
        url.setResourceValue_forKey_error(Some(properties.as_ref()), NSURLQuarantinePropertiesKey)
    }
    .map_err(|e| e.localizedDescription().to_string())
}

/// Selects `path` in a Finder window.
pub fn reveal_in_finder(path: &Path) -> bool {
    let full = NSString::from_str(&path.to_string_lossy());
    NSWorkspace::sharedWorkspace()
        .selectFile_inFileViewerRootedAtPath(Some(&full), &NSString::from_str(""))
}

/// A modal informational alert with one OK button (main thread only).
pub fn show_notice(title: &str, message: &str) -> bool {
    let Some(mtm) = MainThreadMarker::new() else {
        return false;
    };
    let alert = NSAlert::new(mtm);
    alert.setMessageText(&NSString::from_str(title));
    alert.setInformativeText(&NSString::from_str(message));
    alert.addButtonWithTitle(&NSString::from_str("OK"));
    alert.runModal();
    true
}

/// Sets (or clears, for 0) the Dock badge. Main thread only.
pub fn set_dock_badge(count: u64) -> bool {
    let Some(mtm) = MainThreadMarker::new() else {
        return false;
    };
    let label = (count > 0).then(|| {
        NSString::from_str(&if count > 9999 {
            "9999+".to_owned()
        } else {
            count.to_string()
        })
    });
    NSApplication::sharedApplication(mtm)
        .dockTile()
        .setBadgeLabel(label.as_deref());
    true
}
