//! C ABI for a later mobile shell. The desktop app does not need to link this.

use std::ffi::{CStr, CString};
use std::os::raw::c_char;
use std::ptr;

use crate::browser::Browser;

pub struct Handle {
    browser: std::sync::Arc<Browser>,
    last_error: CString,
}

/// # Safety
/// `cyberdog_shutdown` frees the pointer. Do not use it after shutdown.
#[no_mangle]
pub unsafe extern "C" fn cyberdog_open() -> *mut Handle {
    let profile = crate::browser::default_profile();
    match Browser::open(&profile) {
        Ok(browser) => Box::into_raw(Box::new(Handle {
            browser,
            last_error: CString::new("").unwrap(),
        })),
        Err(_) => ptr::null_mut(),
    }
}

/// # Safety
/// `dog` comes from `cyberdog_open`. `url` is a NUL-terminated string.
#[no_mangle]
pub unsafe extern "C" fn cyberdog_navigate(dog: *mut Handle, url: *const c_char) -> i32 {
    let Some(handle) = handle_mut(dog) else {
        return -1;
    };
    let Some(url) = c_str(url) else {
        handle.last_error = c_message("url is null");
        return -1;
    };
    match handle.browser.navigate(&url) {
        Ok(_) => {
            handle.last_error = CString::new("").unwrap();
            0
        }
        Err(err) => {
            handle.last_error = c_message(&err.to_string());
            -1
        }
    }
}

/// # Safety
/// The returned string is freed with `cyberdog_string_free`.
#[no_mangle]
pub unsafe extern "C" fn cyberdog_page_html(dog: *mut Handle) -> *mut c_char {
    let Some(handle) = handle_mut(dog) else {
        return ptr::null_mut();
    };
    let Some(page) = handle.browser.page() else {
        handle.last_error = c_message("no page");
        return ptr::null_mut();
    };
    CString::new(page.html)
        .map(|text| text.into_raw())
        .unwrap_or(ptr::null_mut())
}

/// # Safety
/// `text` was returned by `cyberdog_page_html`, or it is null.
#[no_mangle]
pub unsafe extern "C" fn cyberdog_string_free(text: *mut c_char) {
    if !text.is_null() {
        drop(CString::from_raw(text));
    }
}

/// # Safety
/// `dog` comes from `cyberdog_open`. The pointer is valid until the next call
/// on the same handle.
#[no_mangle]
pub unsafe extern "C" fn cyberdog_last_error(dog: *mut Handle) -> *const c_char {
    let Some(handle) = handle_mut(dog) else {
        return ptr::null();
    };
    if handle.last_error.as_bytes().is_empty() {
        return ptr::null();
    }
    handle.last_error.as_ptr()
}

/// # Safety
/// `dog` comes from `cyberdog_open` and is not used again.
#[no_mangle]
pub unsafe extern "C" fn cyberdog_shutdown(dog: *mut Handle) {
    if !dog.is_null() {
        drop(Box::from_raw(dog));
    }
}

unsafe fn handle_mut<'a>(dog: *mut Handle) -> Option<&'a mut Handle> {
    if dog.is_null() {
        None
    } else {
        Some(&mut *dog)
    }
}

fn c_message(text: &str) -> CString {
    CString::new(text.replace('\0', " ")).unwrap_or_else(|_| CString::new("error").unwrap())
}

unsafe fn c_str(text: *const c_char) -> Option<String> {
    if text.is_null() {
        None
    } else {
        CStr::from_ptr(text)
            .to_str()
            .ok()
            .map(|text| text.to_string())
    }
}
