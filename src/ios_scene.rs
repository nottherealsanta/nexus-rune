//! iOS scene delegate shim.
//!
//! iOS 27 refuses to launch an app without the UIScene lifecycle, and UIKit asserts that the
//! `UISceneDelegateClassName` class conforms to `UISceneDelegate`. Rune's `RuneIosSceneDelegate`
//! (pinned rev e071ec47) implements the methods but does not declare the protocol, so the scene
//! fails with "representation's delegateClass must conform to UISceneDelegate protocol".
//!
//! `NexusSceneDelegate` declares `UIWindowSceneDelegate` and implements the methods Rune's delegate
//! has, each passing the call to one `RuneIosSceneDelegate` instance (the app has a single scene).
//! `nexus ios` names this class in Info.plist. Drop the shim once Rune declares the protocol itself.

use std::sync::atomic::{AtomicPtr, AtomicUsize, Ordering};

use objc2::runtime::{AnyClass, AnyObject, AnyProtocol, ClassBuilder, Sel};
use objc2::{msg_send, sel};

const RUNE_DELEGATE: &std::ffi::CStr = c"RuneIosSceneDelegate";

static INNER: AtomicPtr<AnyObject> = AtomicPtr::new(std::ptr::null_mut());

/// The Rune scene delegate every call goes to; created on first use (after Rune registered it).
fn inner() -> Option<&'static AnyObject> {
    let mut cur = INNER.load(Ordering::Acquire);
    if cur.is_null() {
        let Some(cls) = AnyClass::get(RUNE_DELEGATE) else {
            eprintln!("nexus: {RUNE_DELEGATE:?} is not registered");
            return None;
        };
        // SAFETY: `+new` on an NSObject subclass returns a retained instance; kept for the app's life.
        cur = unsafe { msg_send![cls, new] };
        INNER.store(cur, Ordering::Release);
    }
    // SAFETY: the instance is never released.
    unsafe { cur.as_ref() }
}

extern "C" fn will_connect(this: *mut AnyObject, _cmd: Sel, scene: *mut AnyObject, session: *mut AnyObject, options: *mut AnyObject) {
    eprintln!("nexus: scene willConnect");
    if let Some(d) = inner() {
        // SAFETY: same selector and arguments UIKit passed us, on the main thread.
        let _: () = unsafe { msg_send![d, scene: scene, willConnectToSession: session, options: options] };
    }
    eprintln!("nexus: scene connected");
    // SAFETY: `this` is our delegate instance; the selector is registered in `register`.
    let _: () = unsafe { msg_send![this, performSelector: sel!(nexusDiag), withObject: std::ptr::null::<AnyObject>(), afterDelay: 2.0f64] };
}

/// `-description` of an object, or of its KVC value for `key` (read through `valueForKey:`, which boxes structs).
unsafe fn describe(obj: *mut AnyObject, key: Option<&std::ffi::CStr>) -> String {
    if obj.is_null() { return "nil".into(); }
    let mut target = obj;
    if let Some(key) = key {
        let Some(ns) = AnyClass::get(c"NSString") else { return "?".into() };
        let k: *mut AnyObject = msg_send![ns, stringWithUTF8String: key.as_ptr()];
        target = msg_send![obj, valueForKey: k];
        if target.is_null() { return "nil".into(); }
    }
    let desc: *mut AnyObject = msg_send![target, description];
    let text: *const std::ffi::c_char = if desc.is_null() { std::ptr::null() } else { msg_send![desc, UTF8String] };
    if text.is_null() { "?".into() } else { unsafe { std::ffi::CStr::from_ptr(text) }.to_string_lossy().replace('\n', " ") }
}

/// Rune's `view` calls and `poll` ticks since launch (a rough frame count).
pub static VIEWS: AtomicUsize = AtomicUsize::new(0);
pub static POLLS: AtomicUsize = AtomicUsize::new(0);

/// Logs the window, Rune view and Metal layer state, then again later (visible in the device console).
extern "C" fn diag(this: *mut AnyObject, _cmd: Sel) {
    let Some(d) = inner() else { return };
    // SAFETY: main-thread UIKit queries on objects Rune created; every pointer is checked for nil first.
    unsafe {
        let w: *mut AnyObject = msg_send![d, window];
        if w.is_null() { eprintln!("nexus: diag: no window retained"); return; }
        let key: bool = msg_send![w, isKeyWindow];
        let hidden: bool = msg_send![w, isHidden];
        let vc: *mut AnyObject = msg_send![w, rootViewController];
        let v: *mut AnyObject = if vc.is_null() { std::ptr::null_mut() } else { msg_send![vc, view] };
        let layer: *mut AnyObject = if v.is_null() { std::ptr::null_mut() } else { msg_send![v, layer] };
        let k = |key: &std::ffi::CStr| describe(layer, Some(key));
        eprintln!(
            "nexus: diag: window key={key} hidden={hidden} view={} | layer drawableSize={} contentsScale={} pixelFormat={} device={} opaque={} framebufferOnly={} hidden={} opacity={} bounds={} | views={} polls={}",
            describe(v, None), k(c"drawableSize"), k(c"contentsScale"), k(c"pixelFormat"), k(c"device"), k(c"opaque"),
            k(c"framebufferOnly"), k(c"hidden"), k(c"opacity"), k(c"bounds"),
            VIEWS.load(Ordering::Relaxed), POLLS.load(Ordering::Relaxed),
        );
    }
    if AGAIN.swap(false, Ordering::Relaxed) {
        // SAFETY: `this` is our delegate instance; the selector is registered in `register`.
        let _: () = unsafe { msg_send![this, performSelector: sel!(nexusDiag), withObject: std::ptr::null::<AnyObject>(), afterDelay: 3.0f64] };
    }
}

static AGAIN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);

extern "C" fn open_urls(_this: *mut AnyObject, _cmd: Sel, scene: *mut AnyObject, contexts: *mut AnyObject) {
    if let Some(d) = inner() {
        // SAFETY: as above.
        let _: () = unsafe { msg_send![d, scene: scene, openURLContexts: contexts] };
    }
}

extern "C" fn continue_activity(_this: *mut AnyObject, _cmd: Sel, scene: *mut AnyObject, activity: *mut AnyObject) {
    if let Some(d) = inner() {
        // SAFETY: as above.
        let _: () = unsafe { msg_send![d, scene: scene, continueUserActivity: activity] };
    }
}

extern "C" fn window(_this: *mut AnyObject, _cmd: Sel) -> *mut AnyObject {
    // SAFETY: `window` returns a `UIWindow *` or nil.
    inner().map_or(std::ptr::null_mut(), |d| unsafe { msg_send![d, window] })
}

extern "C" fn set_window(_this: *mut AnyObject, _cmd: Sel, w: *mut AnyObject) {
    if let Some(d) = inner() {
        // SAFETY: `setWindow:` takes a `UIWindow *` or nil.
        let _: () = unsafe { msg_send![d, setWindow: w] };
    }
}

/// Registers `NexusSceneDelegate`; call before `App::run` (UIKit resolves the class at scene creation).
pub fn register() {
    // NEXUS_RUNE_LOG=1 (launch with --environment-variables) turns on Rune's GPU backend log.
    if std::env::var_os("NEXUS_RUNE_LOG").is_some_and(|v| v != "0") {
        // SAFETY: called from `start` before any other thread reads the environment.
        unsafe { std::env::set_var("RUNE_GPU_LOG", "1") };
    }
    let Some(superclass) = AnyClass::get(c"NSObject") else { return };
    let Some(mut builder) = ClassBuilder::new(c"NexusSceneDelegate", superclass) else { return };
    for name in [c"UISceneDelegate", c"UIWindowSceneDelegate"] {
        match AnyProtocol::get(name) {
            Some(proto) => { let _ = builder.add_protocol(proto); }
            None => eprintln!("nexus: protocol {name:?} not found"),
        }
    }
    type P = *mut AnyObject;
    // SAFETY: each signature matches the UIWindowSceneDelegate method it implements.
    unsafe {
        builder.add_method(sel!(scene:willConnectToSession:options:), will_connect as extern "C" fn(P, Sel, P, P, P));
        builder.add_method(sel!(scene:openURLContexts:), open_urls as extern "C" fn(P, Sel, P, P));
        builder.add_method(sel!(scene:continueUserActivity:), continue_activity as extern "C" fn(P, Sel, P, P));
        builder.add_method(sel!(nexusDiag), diag as extern "C" fn(P, Sel));
        builder.add_method(sel!(window), window as extern "C" fn(P, Sel) -> P);
        builder.add_method(sel!(setWindow:), set_window as extern "C" fn(P, Sel, P));
    }
    builder.register();
    eprintln!("nexus: NexusSceneDelegate registered");
}
