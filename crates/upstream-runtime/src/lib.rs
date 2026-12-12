//! The unmodified FixBrowser 0.4 language engine and FixProxy host libraries.
//!
//! A runtime belongs to its creating thread. Both its support modules and the
//! official site-script pack are embedded at build time; profile scripts are
//! explicit overrides. JSON is only the Rust/FixScript runner boundary, not a
//! replacement for FixScript values or its class/token-processor semantics.

use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::marker::PhantomData;
use std::path::{Component, Path};
use std::ptr::NonNull;
use std::rc::Rc;

#[repr(C)]
struct NativeRuntime {
    _private: [u8; 0],
}
type DropCallbackFn = unsafe extern "C" fn(*mut c_void);
type CallbackFn = unsafe extern "C" fn(*mut c_void, *const c_char, *mut c_int) -> *mut c_char;
type Callback = Box<dyn Fn(&str) -> Result<String, String> + Send + Sync>;

extern "C" {
    fn cyberdog_runtime_new(
        modules: *const c_char,
        scripts: *const c_char,
        profile: *const c_char,
    ) -> *mut NativeRuntime;
    fn cyberdog_runtime_free(runtime: *mut NativeRuntime);
    fn cyberdog_runtime_set_time_limit(runtime: *mut NativeRuntime, milliseconds: c_int);
    fn cyberdog_runtime_register(
        runtime: *mut NativeRuntime,
        name: *const c_char,
        callback: CallbackFn,
        data: *mut c_void,
        drop: DropCallbackFn,
    ) -> c_int;
    fn cyberdog_runtime_run(
        runtime: *mut NativeRuntime,
        module: *const c_char,
        function: *const c_char,
        json: *const c_char,
        failed: *mut c_int,
    ) -> *mut c_char;
    fn cyberdog_runtime_take_logs(runtime: *mut NativeRuntime) -> *mut c_char;
    fn cyberdog_copy_buffer(bytes: *const c_char, length: usize) -> *mut c_char;
    fn cyberdog_buffer_free(bytes: *mut c_void);
    fn cyberdog_asset_count() -> usize;
    fn cyberdog_asset_name(index: usize) -> *const c_char;
    fn cyberdog_asset_bytes(index: usize, length: *mut usize) -> *const u8;
}

pub struct Runtime {
    native: NonNull<NativeRuntime>,
    _thread_bound: PhantomData<Rc<()>>,
}
impl Runtime {
    pub fn new(module_root: &Path, scripts_root: &Path, profile: &Path) -> Result<Self, String> {
        install_resources(profile)?;
        let modules = path_string(module_root)?;
        let scripts = path_string(scripts_root)?;
        let profile = path_string(profile)?;
        // SAFETY: all strings remain alive for the call; C copies them before returning.
        let native = NonNull::new(unsafe {
            cyberdog_runtime_new(modules.as_ptr(), scripts.as_ptr(), profile.as_ptr())
        })
        .ok_or("could not allocate upstream FixScript heap")?;
        Ok(Self {
            native,
            _thread_bound: PhantomData,
        })
    }
    pub fn register_callback<F>(&mut self, name: &str, callback: F) -> Result<(), String>
    where
        F: Fn(&str) -> Result<String, String> + Send + Sync + 'static,
    {
        if !(name.ends_with("#0") || name.ends_with("#1")) {
            return Err("bridge callbacks accept zero arguments or one string argument".into());
        }
        let name = CString::new(name).map_err(|_| "native function name contains NUL")?;
        let callback: Box<Callback> = Box::new(Box::new(callback));
        let data = Box::into_raw(callback).cast();
        // SAFETY: C owns the stable box until the last root/task heap releases
        // the runtime, then calls drop_callback on the same allocation.
        let ok = unsafe {
            cyberdog_runtime_register(
                self.native.as_ptr(),
                name.as_ptr(),
                call_callback,
                data,
                drop_callback,
            )
        };
        if ok == 0 {
            unsafe { drop_callback(data) };
            return Err("could not register native callback".into());
        }
        Ok(())
    }
    pub fn set_time_limit_ms(&mut self, milliseconds: u32) {
        // SAFETY: the runtime is exclusively borrowed and bound to this thread.
        unsafe {
            cyberdog_runtime_set_time_limit(
                self.native.as_ptr(),
                milliseconds.clamp(1, i32::MAX as u32) as i32,
            )
        };
    }
    /// Invoke a runner function of arity one. `function` includes its `#1` suffix.
    pub fn run_json(&mut self, module: &str, function: &str, json: &str) -> Result<String, String> {
        let module = CString::new(module).map_err(|_| "module name contains NUL")?;
        let function = CString::new(function).map_err(|_| "function name contains NUL")?;
        let json = CString::new(json).map_err(|_| "JSON input contains an unescaped NUL")?;
        let mut failed = 0;
        // SAFETY: argument strings are valid throughout this synchronous call.
        let output = unsafe {
            cyberdog_runtime_run(
                self.native.as_ptr(),
                module.as_ptr(),
                function.as_ptr(),
                json.as_ptr(),
                &mut failed,
            )
        };
        let output = take_native_string(output)?;
        if failed == 0 {
            Ok(output)
        } else {
            Err(output)
        }
    }
    /// Drain upstream `log()` output, including dispatch errors that upstream catches.
    pub fn take_logs(&mut self) -> String {
        // SAFETY: returned string is uniquely owned and freed by take_native_string.
        take_native_string(unsafe { cyberdog_runtime_take_logs(self.native.as_ptr()) })
            .unwrap_or_default()
    }
}
impl Drop for Runtime {
    fn drop(&mut self) {
        // SAFETY: the heap is uniquely owned and freed before callback boxes.
        unsafe { cyberdog_runtime_free(self.native.as_ptr()) };
    }
}
fn path_string(path: &Path) -> Result<CString, String> {
    let text = path
        .to_str()
        .ok_or("upstream runtime paths must be valid UTF-8")?;
    CString::new(text).map_err(|_| "upstream runtime path contains NUL".into())
}
fn take_native_string(pointer: *mut c_char) -> Result<String, String> {
    if pointer.is_null() {
        return Err("upstream runtime did not return a string".into());
    }
    // SAFETY: C returns a NUL-terminated malloc allocation; use matching C free.
    let text = unsafe { CStr::from_ptr(pointer) }
        .to_string_lossy()
        .into_owned();
    unsafe { cyberdog_buffer_free(pointer.cast()) };
    Ok(text)
}
unsafe extern "C" fn drop_callback(data: *mut c_void) {
    // SAFETY: C calls this exactly once after every heap has stopped using it.
    unsafe { drop(Box::from_raw(data.cast::<Callback>())) };
}
unsafe extern "C" fn call_callback(
    data: *mut c_void,
    input: *const c_char,
    failed: *mut c_int,
) -> *mut c_char {
    // SAFETY: data is the stable registered callback box; input belongs to C for
    // this call. Catch panics so none can cross the language/ABI boundary.
    let callback = unsafe { &*data.cast::<Callback>() };
    let input = unsafe { CStr::from_ptr(input) }.to_string_lossy();
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| callback(&input)));
    let (text, error) = match result {
        Ok(Ok(value)) => (value, false),
        Ok(Err(error)) => (error, true),
        Err(_) => ("CyberDog native callback panicked".into(), true),
    };
    unsafe { *failed = i32::from(error) };
    let text = text.replace('\0', "\\0");
    // SAFETY: C allocates its own copy before the Rust string goes out of scope.
    unsafe { cyberdog_copy_buffer(text.as_ptr().cast(), text.len()) }
}
fn install_resources(profile: &Path) -> Result<(), String> {
    let root = profile.join("upstream/scripts");
    std::fs::create_dir_all(&root).map_err(|err| err.to_string())?;
    // SAFETY: all asset pointers refer to generated immutable static arrays.
    for index in 0..unsafe { cyberdog_asset_count() } {
        let name = unsafe { CStr::from_ptr(cyberdog_asset_name(index)) }
            .to_str()
            .map_err(|err| err.to_string())?;
        let Some(relative) = name.strip_prefix("script/") else {
            continue;
        };
        // The upstream Resource helper needs actual files. Modules themselves
        // stay embedded and load through the rooted loader.
        if relative.ends_with(".fix") {
            continue;
        }
        let path = Path::new(relative);
        if path
            .components()
            .any(|part| !matches!(part, Component::Normal(_)))
        {
            return Err("invalid embedded script resource path".into());
        }
        let destination = root.join(path);
        if let Some(parent) = destination.parent() {
            std::fs::create_dir_all(parent).map_err(|err| err.to_string())?;
        }
        let mut length = 0;
        let bytes =
            unsafe { std::slice::from_raw_parts(cyberdog_asset_bytes(index, &mut length), length) };
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&destination)
        {
            Ok(mut file) => {
                use std::io::Write;
                file.write_all(bytes).map_err(|err| err.to_string())?;
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error.to_string()),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn temp(name: &str) -> std::path::PathBuf {
        let path =
            std::env::temp_dir().join(format!("cyberdog-upstream-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        path
    }
    #[test]
    fn executes_actual_upstream_classes_and_imports_without_source_checkout() {
        let root = temp("classes");
        std::fs::write(
            root.join("fixture.fix"),
            r#"
use "classes";
class Greeting { static function make(name: String): String { return "Hello, " + name; } }
function run(value: String): String { return Greeting::make(value); }
"#,
        )
        .unwrap();
        let mut runtime = Runtime::new(
            &root,
            &root.join("missing-script-root"),
            &root.join("profile"),
        )
        .unwrap();
        assert_eq!(
            runtime.run_json("fixture", "run#1", "world").unwrap(),
            "Hello, world"
        );
        assert!(root
            .join("profile/upstream/scripts/dispatch/css/bootstrap.min-4.3.1.css")
            .is_file());
    }
    #[test]
    fn native_callback_errors_and_panics_do_not_cross_ffi() {
        let root = temp("callbacks");
        std::fs::write(
            root.join("fixture.fix"),
            "function run(input) { return test_native(input); }",
        )
        .unwrap();
        let mut runtime = Runtime::new(&root, &root, &root.join("profile")).unwrap();
        runtime
            .register_callback("test_native#1", |input| Ok(format!("native:{input}")))
            .unwrap();
        assert_eq!(
            runtime.run_json("fixture", "run#1", "value").unwrap(),
            "native:value"
        );
        runtime
            .register_callback("test_native#1", |_| Err("policy denied".into()))
            .unwrap();
        assert!(runtime
            .run_json("fixture", "run#1", "")
            .unwrap_err()
            .contains("policy denied"));
        runtime
            .register_callback("test_native#1", |_| panic!("intentional callback panic"))
            .unwrap();
        assert!(runtime
            .run_json("fixture", "run#1", "")
            .unwrap_err()
            .contains("native callback panicked"));
    }
    #[cfg(windows)]
    #[test]
    fn windows_io_errors_preserve_unicode_and_failed_process_cleanup() {
        let root = temp("windows-io-errors");
        std::fs::write(
            root.join("fixture.fix"),
            "function directory(input) { return path_get_files(input); }\n\
             function process(input) { return process_create([input], 0, 0, 0); }",
        )
        .unwrap();
        let mut runtime = Runtime::new(&root, &root, &root.join("profile")).unwrap();
        let missing = root.join("missing-\u{00e9}").join("child");
        let error = runtime
            .run_json("fixture", "directory#1", missing.to_str().unwrap())
            .unwrap_err();
        assert!(error.contains("missing-\u{00e9}"), "{error}");
        for _ in 0..3 {
            let error = runtime
                .run_json("fixture", "process#1", root.join("absent.exe").to_str().unwrap())
                .unwrap_err();
            assert!(error.contains("can't start process"), "{error}");
        }
        drop(runtime);
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn callbacks_remain_alive_until_an_outstanding_task_heap_finishes() {
        use std::sync::{
            atomic::{AtomicBool, Ordering},
            Arc,
        };
        let root = temp("task-lifetime");
        std::fs::write(
            root.join("fixture.fix"),
            r#"
use "classes";
import "task/task";
function child(input) { return test_native(input); }
function run(input) { Task::create(child#1, [input]); return "started"; }
"#,
        )
        .unwrap();
        let mut runtime = Runtime::new(&root, &root, &root.join("profile")).unwrap();
        let started = Arc::new(AtomicBool::new(false));
        let release = Arc::new(AtomicBool::new(false));
        let probe = Arc::new(());
        let (started2, release2, probe2) = (started.clone(), release.clone(), probe.clone());
        runtime
            .register_callback("test_native#1", move |input| {
                let _keep_alive = &probe2;
                started2.store(true, Ordering::Release);
                while !release2.load(Ordering::Acquire) {
                    std::thread::sleep(std::time::Duration::from_millis(1));
                }
                Ok(input.to_owned())
            })
            .unwrap();
        assert_eq!(
            runtime.run_json("fixture", "run#1", "payload").unwrap(),
            "started"
        );
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while !started.load(Ordering::Acquire) && std::time::Instant::now() < deadline {
            std::thread::yield_now();
        }
        assert!(
            started.load(Ordering::Acquire),
            "upstream task did not start"
        );
        drop(runtime);
        assert_eq!(
            Arc::strong_count(&probe),
            2,
            "callback freed while task still executing"
        );
        release.store(true, Ordering::Release);
        while Arc::strong_count(&probe) > 1 && std::time::Instant::now() < deadline {
            std::thread::yield_now();
        }
        assert_eq!(
            Arc::strong_count(&probe),
            1,
            "callback leaked after task heap finished"
        );
    }
    #[test]
    fn instruction_timeout_stops_an_infinite_loop() {
        let root = temp("deadline");
        std::fs::write(
            root.join("fixture.fix"),
            "function run(input) { while (true) {} return input; }",
        )
        .unwrap();
        let mut runtime = Runtime::new(&root, &root, &root.join("profile")).unwrap();
        runtime.set_time_limit_ms(50);
        let start = std::time::Instant::now();
        assert!(runtime.run_json("fixture", "run#1", "").is_err());
        assert!(start.elapsed() < std::time::Duration::from_secs(2));
    }
}
