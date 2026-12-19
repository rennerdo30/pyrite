//! C ABI for the pyrite mod.
//!
//! Rules: coarse calls only, plain `#[repr(C)]` data, no JVM attach, no panics
//! across the boundary (release builds abort on panic). Bump [`PYRITE_ABI_VERSION`]
//! on every incompatible change; Java refuses to run on a mismatch.

/// ABI version checked by the Java side at load time.
pub const PYRITE_ABI_VERSION: u32 = 1;

/// Returns the ABI version of this library.
#[unsafe(no_mangle)]
pub extern "C" fn pyrite_abi_version() -> u32 {
    PYRITE_ABI_VERSION
}

/// Writes the crate version as UTF-8 into `buf` (not NUL-terminated).
/// Returns the full length; copies at most `cap` bytes.
///
/// # Safety
/// `buf` must be valid for `cap` writable bytes, or `cap` must be 0.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pyrite_version(buf: *mut u8, cap: usize) -> usize {
    let v = env!("CARGO_PKG_VERSION").as_bytes();
    let n = v.len().min(cap);
    if n > 0 {
        // SAFETY: caller guarantees `buf` holds `cap >= n` bytes.
        unsafe { std::ptr::copy_nonoverlapping(v.as_ptr(), buf, n) };
    }
    v.len()
}

/// Empty call, used to measure raw downcall cost.
#[unsafe(no_mangle)]
pub extern "C" fn pyrite_noop() {}

/// Sums `len` longs. Used to measure downcall cost with an off-heap argument.
///
/// # Safety
/// `ptr` must point to `len` readable `i64`s, or `len` must be 0.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pyrite_sum_i64(ptr: *const i64, len: usize) -> i64 {
    if len == 0 {
        return 0;
    }
    // SAFETY: caller guarantees the slice is valid.
    let s = unsafe { std::slice::from_raw_parts(ptr, len) };
    s.iter().fold(0i64, |a, &b| a.wrapping_add(b))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn handshake() {
        assert_eq!(pyrite_abi_version(), PYRITE_ABI_VERSION);
        let mut b = [0u8; 32];
        let n = unsafe { pyrite_version(b.as_mut_ptr(), b.len()) };
        assert_eq!(&b[..n], env!("CARGO_PKG_VERSION").as_bytes());
        let v = [1i64, 2, 3];
        assert_eq!(unsafe { pyrite_sum_i64(v.as_ptr(), 3) }, 6);
    }
}
