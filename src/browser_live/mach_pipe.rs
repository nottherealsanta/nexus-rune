// Adapted from opencode-rune browser-pane, MIT License, Copyright (c) 2026 Anomaly.
//! Receive IOSurface frames over a private Mach bootstrap service.

use std::collections::HashMap;
use std::ffi::{CString, c_char, c_void};
use std::sync::{Arc, Mutex, atomic::{AtomicBool, Ordering}};
use std::thread::{self, JoinHandle};
use rune_media_av::{NativeSurface, native_surface::{ColorInfo, macos::PixelBuffer}};

type Port = u32;
const RECEIVE: u32 = 1;
const COMPLEX: u32 = 0x8000_0000;
const PORT_SEND: u8 = 17;
const PORT_DESCRIPTOR: u8 = 0;

#[repr(C)]
#[derive(Default, Clone, Copy)]
struct Header { bits: u32, size: u32, remote: Port, local: Port, voucher: Port, id: i32 }
#[repr(C)]
#[derive(Default, Clone, Copy)]
struct Body { count: u32 }
#[repr(C)]
#[derive(Default, Clone, Copy)]
struct Descriptor { name: Port, pad1: u32, pad2: u16, disposition: u8, kind: u8 }
#[repr(C)]
#[derive(Default, Clone, Copy)]
struct Frame { header: Header, body: Body, port: Descriptor, tab_id: u64, frame_id: u64, width: u32, height: u32 }
#[repr(C)]
#[derive(Default)]
struct Message { frame: Frame, trailer_a: [u8; 32], trailer_b: [u8; 32] }

unsafe extern "C" {
    fn mach_task_self() -> Port;
    fn task_get_special_port(task: Port, which: i32, port: *mut Port) -> i32;
    fn mach_port_allocate(task: Port, right: u32, port: *mut Port) -> i32;
    fn mach_port_insert_right(task: Port, name: Port, poly: Port, disposition: u32) -> i32;
    fn mach_port_deallocate(task: Port, name: Port) -> i32;
    fn mach_port_mod_refs(task: Port, name: Port, right: u32, delta: i32) -> i32;
    fn bootstrap_register2(bootstrap: Port, name: *const c_char, port: Port, flags: u64) -> i32;
    fn mach_msg(msg: *mut Header, option: i32, send_size: u32, receive_size: u32, receive_port: Port, timeout: u32, notify: Port) -> i32;
    fn mach_msg_destroy(msg: *mut Header);
}
#[link(name = "IOSurface", kind = "framework")]
unsafe extern "C" { fn IOSurfaceLookupFromMachPort(port: Port) -> *mut c_void; }
#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" { fn CFRelease(object: *const c_void); }

pub type Surfaces = Arc<Mutex<HashMap<u64, NativeSurface>>>;

pub struct MachReceiver {
    pub service_name: String,
    port: Port,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl MachReceiver {
    pub fn start(surfaces: Surfaces, unique_tag: u64) -> Result<Self, String> {
        let service_name = format!("build.santa.nexus.browser.{}.{}", std::process::id(), unique_tag);
        let name = CString::new(service_name.as_str()).map_err(|e| e.to_string())?;
        let mut bootstrap = 0;
        let mut port = 0;
        // SAFETY: all output pointers are valid, and rights created here are released on every failure.
        unsafe {
            let task = mach_task_self();
            let kr = task_get_special_port(task, 4, &mut bootstrap);
            if kr != 0 { return Err(format!("task_get_special_port: {kr}")); }
            let kr = mach_port_allocate(task, RECEIVE, &mut port);
            if kr != 0 {
                mach_port_deallocate(task, bootstrap);
                return Err(format!("mach_port_allocate: {kr}"));
            }
            let kr = mach_port_insert_right(task, port, port, 20);
            if kr != 0 {
                mach_port_mod_refs(task, port, RECEIVE, -1);
                mach_port_deallocate(task, bootstrap);
                return Err(format!("mach_port_insert_right: {kr}"));
            }
            let kr = bootstrap_register2(bootstrap, name.as_ptr(), port, 0);
            mach_port_deallocate(task, bootstrap);
            if kr != 0 {
                mach_port_deallocate(task, port);
                mach_port_mod_refs(task, port, RECEIVE, -1);
                return Err(format!("bootstrap_register2: {kr}"));
            }
        }
        let stop = Arc::new(AtomicBool::new(false));
        let stopping = stop.clone();
        let handle = thread::Builder::new().name("nexus-browser-mach".into()).spawn(move || {
            while !stopping.load(Ordering::Relaxed) {
                let mut message = Message::default();
                // SAFETY: message is a writable C-layout receive buffer; the port lives until join.
                let kr = unsafe { mach_msg(&mut message.frame.header, 0x2 | 0x100, 0, std::mem::size_of::<Message>() as u32, port, 100, 0) };
                if kr != 0 { continue; }
                let f = &mut message.frame;
                let valid = f.header.id == 0x4345_4632 && f.header.bits & COMPLEX != 0 && f.header.size >= std::mem::size_of::<Frame>() as u32
                    && f.body.count == 1 && f.port.kind == PORT_DESCRIPTOR && f.port.disposition == PORT_SEND
                    && f.port.name != 0 && f.port.name != u32::MAX;
                if !valid {
                    // SAFETY: this is a complete kernel-delivered message.
                    unsafe { mach_msg_destroy(&mut f.header); }
                    continue;
                }
                // SAFETY: the validated descriptor owns a send right; lookup returns an owned surface.
                let raw = unsafe { IOSurfaceLookupFromMachPort(f.port.name) };
                unsafe { mach_port_deallocate(mach_task_self(), f.port.name); }
                if raw.is_null() { continue; }
                // SAFETY: the engine sends completed IOSurfaces; PixelBuffer retains the surface.
                let buffer = unsafe { PixelBuffer::from_iosurface(raw, ColorInfo::default()) };
                unsafe { CFRelease(raw); }
                if let Ok(buffer) = buffer {
                    let surface = surfaces.lock().unwrap_or_else(|e| e.into_inner()).get(&f.tab_id).cloned();
                    if let Some(surface) = surface { let _ = surface.push(buffer, f.frame_id); }
                }
            }
        });
        match handle {
            Ok(thread) => Ok(Self { service_name, port, stop, thread: Some(thread) }),
            Err(e) => {
                unsafe { mach_port_deallocate(mach_task_self(), port); mach_port_mod_refs(mach_task_self(), port, RECEIVE, -1); }
                Err(e.to_string())
            }
        }
    }
}

impl Drop for MachReceiver {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() { let _ = thread.join(); }
        // SAFETY: the receiver thread has stopped; these are the rights created by start.
        unsafe { mach_port_deallocate(mach_task_self(), self.port); mach_port_mod_refs(mach_task_self(), self.port, RECEIVE, -1); }
    }
}
