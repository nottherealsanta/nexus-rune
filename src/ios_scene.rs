//! iOS scene delegate shim.
//!
//! iOS 27 refuses to launch an app without the UIScene lifecycle, and UIKit asserts that the
//! `UISceneDelegateClassName` class conforms to `UISceneDelegate`. Rune's `RuneIosSceneDelegate`
//! (pinned rev e071ec47) implements the methods but does not declare the protocol, so the scene
//! fails with "representation's delegateClass must conform to UISceneDelegate protocol".
//!
//! `NexusSceneDelegate` declares `UIWindowSceneDelegate` and forwards every message it does not
//! implement to one `RuneIosSceneDelegate` instance (the app has a single scene). `nexus ios` names
//! this class in Info.plist. Drop the shim once Rune declares the protocol itself.

use std::sync::atomic::{AtomicPtr, Ordering};

use objc2::runtime::{AnyClass, AnyObject, AnyProtocol, Bool, ClassBuilder, Sel};
use objc2::{msg_send, sel};

const RUNE_DELEGATE: &std::ffi::CStr = c"RuneIosSceneDelegate";

static INNER: AtomicPtr<AnyObject> = AtomicPtr::new(std::ptr::null_mut());

/// The Rune scene delegate everything forwards to; created on first use (after Rune registered it).
fn inner() -> *mut AnyObject {
    let cur = INNER.load(Ordering::Acquire);
    if !cur.is_null() {
        return cur;
    }
    let Some(cls) = AnyClass::get(RUNE_DELEGATE) else { return std::ptr::null_mut() };
    // SAFETY: `+new` on an NSObject subclass returns a retained instance; it is kept for the app's life.
    let obj: *mut AnyObject = unsafe { msg_send![cls, new] };
    INNER.store(obj, Ordering::Release);
    obj
}

extern "C" fn responds_to_selector(this: *mut AnyObject, _cmd: Sel, sel: Sel) -> Bool {
    // SAFETY: `this` is a live instance of our class, sent on the main thread by UIKit.
    let own = unsafe { (*this).class() }.responds_to(sel);
    let rune = AnyClass::get(RUNE_DELEGATE).is_some_and(|c| c.responds_to(sel));
    Bool::new(own || rune)
}

extern "C" fn forwarding_target(_this: *mut AnyObject, _cmd: Sel, sel: Sel) -> *mut AnyObject {
    if AnyClass::get(RUNE_DELEGATE).is_some_and(|c| c.responds_to(sel)) { inner() } else { std::ptr::null_mut() }
}

/// Registers `NexusSceneDelegate`; call before `App::run` (UIKit resolves the class at scene creation).
pub fn register() {
    let Some(superclass) = AnyClass::get(c"NSObject") else { return };
    let Some(mut builder) = ClassBuilder::new(c"NexusSceneDelegate", superclass) else { return };
    for name in [c"UISceneDelegate", c"UIWindowSceneDelegate"] {
        if let Some(proto) = AnyProtocol::get(name) {
            let _ = builder.add_protocol(proto);
        }
    }
    // SAFETY: the signatures match NSObject's `respondsToSelector:` and `forwardingTargetForSelector:`.
    unsafe {
        builder.add_method(
            sel!(respondsToSelector:),
            responds_to_selector as extern "C" fn(*mut AnyObject, Sel, Sel) -> Bool,
        );
        builder.add_method(
            sel!(forwardingTargetForSelector:),
            forwarding_target as extern "C" fn(*mut AnyObject, Sel, Sel) -> *mut AnyObject,
        );
    }
    builder.register();
}
