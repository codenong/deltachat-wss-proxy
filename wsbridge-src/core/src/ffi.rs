//! C API for the iOS app (and any other embedder).

use std::ffi::{c_char, c_int, CStr};

use crate::{Bridge, Config};

unsafe fn put(buf: *mut c_char, len: usize, msg: &str) {
    if buf.is_null() || len == 0 {
        return;
    }
    let n = msg.len().min(len - 1);
    std::ptr::copy_nonoverlapping(msg.as_ptr(), buf as *mut u8, n);
    *buf.add(n) = 0;
}

/// Starts the bridge. `config` is `key=value` lines (see `Config::from_lines`).
/// Returns NULL and fills `err` on failure.
///
/// # Safety
/// `config` must be a valid C string; `err` must point to `err_len` writable bytes or be NULL.
#[no_mangle]
pub unsafe extern "C" fn wsbridge_start(config: *const c_char, err: *mut c_char, err_len: usize) -> *mut Bridge {
    if config.is_null() {
        put(err, err_len, "config is NULL");
        return std::ptr::null_mut();
    }
    let text = match CStr::from_ptr(config).to_str() {
        Ok(t) => t,
        Err(_) => {
            put(err, err_len, "config is not UTF-8");
            return std::ptr::null_mut();
        }
    };
    match Config::from_lines(text).and_then(Bridge::start) {
        Ok(b) => Box::into_raw(Box::new(b)),
        Err(e) => {
            put(err, err_len, &e);
            std::ptr::null_mut()
        }
    }
}

/// Stops the bridge and frees the handle.
///
/// # Safety
/// `b` must come from `wsbridge_start` and must not be used afterwards.
#[no_mangle]
pub unsafe extern "C" fn wsbridge_stop(b: *mut Bridge) {
    if !b.is_null() {
        Box::from_raw(b).stop();
    }
}

/// Closes all tunnels so that applications reconnect (call on network changes).
///
/// # Safety
/// `b` must be a valid handle.
#[no_mangle]
pub unsafe extern "C" fn wsbridge_network_changed(b: *const Bridge) {
    if let Some(b) = b.as_ref() {
        b.network_changed();
    }
}

/// Number of open tunnels.
///
/// # Safety
/// `b` must be a valid handle.
#[no_mangle]
pub unsafe extern "C" fn wsbridge_active(b: *const Bridge) -> c_int {
    b.as_ref().map(|b| b.active() as c_int).unwrap_or(-1)
}

/// Local listen port (useful when port 0 was requested).
///
/// # Safety
/// `b` must be a valid handle.
#[no_mangle]
pub unsafe extern "C" fn wsbridge_port(b: *const Bridge) -> c_int {
    b.as_ref().map(|b| c_int::from(b.local_addr().port())).unwrap_or(-1)
}

/// Copies the most recent error message into `buf`.
///
/// # Safety
/// `b` must be a valid handle; `buf` must point to `len` writable bytes.
#[no_mangle]
pub unsafe extern "C" fn wsbridge_last_error(b: *const Bridge, buf: *mut c_char, len: usize) {
    if let Some(b) = b.as_ref() {
        put(buf, len, &b.last_error());
    }
}
