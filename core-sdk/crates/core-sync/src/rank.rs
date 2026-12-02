use crate::SdkError;
const DIGITS: &[u8; 62] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";
pub const WIDTH: usize = 16;
const MAX: u128 = 62u128.pow(WIDTH as u32) - 1;

pub(crate) fn decode(key: &[u8]) -> Result<u128, SdkError> {
    if key.len() != WIDTH {
        return Err(SdkError::InvalidArgument);
    }
    let mut n = 0;
    for byte in key {
        let digit = DIGITS
            .binary_search(byte)
            .map_err(|_| SdkError::InvalidArgument)?;
        n = n * 62 + digit as u128;
    }
    if n == 0 || n == MAX {
        return Err(SdkError::InvalidArgument);
    }
    Ok(n)
}
pub fn between(left: Option<&[u8]>, right: Option<&[u8]>) -> Result<[u8; WIDTH], SdkError> {
    let lo = left.map(decode).transpose()?.unwrap_or(0);
    let hi = right.map(decode).transpose()?.unwrap_or(MAX);
    if hi < lo {
        return Err(SdkError::InvalidArgument);
    }
    if hi - lo < 2 {
        return Err(SdkError::VersionConflict);
    }
    let mut n = lo + (hi - lo) / 2;
    let mut key = [b'0'; WIDTH];
    for byte in key.iter_mut().rev() {
        *byte = DIGITS[(n % 62) as usize];
        n /= 62;
    }
    Ok(key)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn order_and_exhaustion() {
        assert_eq!(
            between(Some(b"0000000000000010"), Some(b"0000000000000030")).unwrap(),
            *b"0000000000000020"
        );
        let mid = between(None, None).unwrap();
        assert!(between(None, Some(&mid)).unwrap() < mid);
        assert!(between(Some(&mid), None).unwrap() > mid);
        assert_eq!(
            between(None, Some(b"0000000000000001")),
            Err(SdkError::VersionConflict)
        );
        assert_eq!(
            between(Some(&mid), Some(&mid)),
            Err(SdkError::VersionConflict)
        );
        assert_eq!(
            between(Some(b"short"), None),
            Err(SdkError::InvalidArgument)
        );
    }
}
