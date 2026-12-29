//! What a plugin of Hortobágy Commander can use. The interface is described in docs/plugins.md.

#[cfg(target_arch = "wasm32")]
mod host {
    #[link(wasm_import_module = "hc")]
    unsafe extern "C" {
        pub safe fn size() -> i64;
        pub fn read(offset: i64, to: *mut u8, len: usize) -> i32;
        pub fn write(from: *const u8, len: usize);
        pub fn fail(text: *const u8, len: usize) -> !;
    }
}

/// The tests of a plugin run without the program, so they can only try what does not need the file.
#[cfg(not(target_arch = "wasm32"))]
mod host {
    pub fn size() -> i64 {
        0
    }
    pub unsafe fn read(_: i64, _: *mut u8, _: usize) -> i32 {
        0
    }
    pub unsafe fn write(_: *const u8, _: usize) {}
    pub unsafe fn fail(text: *const u8, len: usize) -> ! {
        panic!("{}", String::from_utf8_lossy(unsafe { std::slice::from_raw_parts(text, len) }))
    }
}

/// Length of the file.
pub fn size() -> u64 {
    host::size() as u64
}

/// Up to `len` bytes at `offset`; fewer at the end of the file.
pub fn read(offset: u64, len: usize) -> Vec<u8> {
    let left = size().saturating_sub(offset).min(1 << 30) as usize;
    let mut b = vec![0; len.min(left)];
    let n = unsafe { host::read(offset as i64, b.as_mut_ptr(), b.len()) };
    b.truncate(n as usize);
    b
}

/// Exactly `N` bytes at `offset`. The file is damaged if they are missing.
pub fn take<const N: usize>(offset: u64) -> [u8; N] {
    read(offset, N).try_into().unwrap_or_else(|_| fail("The file ends too early"))
}

/// Gives the next part of the output.
pub fn write(b: impl AsRef<[u8]>) {
    let b = b.as_ref();
    unsafe { host::write(b.as_ptr(), b.len()) }
}

/// Stops with a message for the user.
pub fn fail(text: &str) -> ! {
    unsafe { host::fail(text.as_ptr(), text.len()) }
}

/// Exports the version of the interface and the description of the plugin.
#[macro_export]
macro_rules! plugin {
    ($info:expr) => {
        #[unsafe(no_mangle)]
        extern "C" fn hc_abi() -> i32 {
            1
        }
        #[unsafe(no_mangle)]
        extern "C" fn hc_info() {
            $crate::write($info);
        }
    };
}
