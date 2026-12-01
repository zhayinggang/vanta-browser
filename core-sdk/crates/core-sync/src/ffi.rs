use crate::{rank, SdkError};
use std::{ptr, slice};

#[no_mangle]
pub extern "C" fn vanta_core_abi_version() -> u32 {
    1
}

/// # Safety
/// Each non-null input must be readable for 16 bytes. Output must be writable for 16 bytes.
#[no_mangle]
pub unsafe extern "C" fn vanta_core_rank_between(
    left: *const u8,
    right: *const u8,
    out: *mut u8,
) -> i32 {
    if out.is_null() {
        return SdkError::InvalidArgument as i32;
    }
    let input = |p: *const u8| {
        if p.is_null() {
            None
        } else {
            Some(unsafe { slice::from_raw_parts(p, rank::WIDTH) })
        }
    };
    match rank::between(input(left), input(right)) {
        Ok(value) => {
            unsafe { ptr::copy_nonoverlapping(value.as_ptr(), out, rank::WIDTH) };
            0
        }
        Err(err) => err as i32,
    }
}
