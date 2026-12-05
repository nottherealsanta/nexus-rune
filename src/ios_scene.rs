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

use std::sync::atomic::{AtomicPtr, Ordering};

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

extern "C" fn will_connect(_this: *mut AnyObject, _cmd: Sel, scene: *mut AnyObject, session: *mut AnyObject, options: *mut AnyObject) {
    eprintln!("nexus: scene willConnect");
    if let Some(d) = inner() {
        // SAFETY: same selector and arguments UIKit passed us, on the main thread.
        let _: () = unsafe { msg_send![d, scene: scene, willConnectToSession: session, options: options] };
    }
    eprintln!("nexus: scene connected");
}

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
        builder.add_method(sel!(window), window as extern "C" fn(P, Sel) -> P);
        builder.add_method(sel!(setWindow:), set_window as extern "C" fn(P, Sel, P));
    }
    builder.register();
    eprintln!("nexus: NexusSceneDelegate registered");
}
