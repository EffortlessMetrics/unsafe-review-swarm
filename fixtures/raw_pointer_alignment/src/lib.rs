pub struct Header(u32);

pub fn read_header(bytes: &[u8]) -> Header {
    assert!(bytes.len() >= core::mem::size_of::<Header>());
    let ptr = bytes.as_ptr();
    // SAFETY: length is checked above, but this fixture intentionally omits an
    // alignment guard so unsafe-review can emit a guard_missing card.
    unsafe { ptr.cast::<Header>().read() }
}

#[cfg(test)]
mod read_header_tests {
    use super::{Header, read_header};

    #[test]
    fn reads_header() {
        // Exercise a valid input without hiding the missing guard in read_header.
        let bytes = [0_u8; size_of::<Header>() + align_of::<Header>() - 1];
        let start = bytes.as_ptr().align_offset(align_of::<Header>());
        assert_eq!(read_header(&bytes[start..]).0, 0);
    }
}
