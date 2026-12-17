//! Bounds-checked, endian-aware primitive reads. Every read returns `None`
//! instead of panicking, so a truncated or corrupt file can never crash us.

#[derive(Clone, Copy)]
pub struct Bytes<'a> {
    pub data: &'a [u8],
    pub big_endian: bool,
}

macro_rules! read_fn {
    ($name:ident, $t:ty, $n:expr) => {
        #[inline]
        pub fn $name(&self, off: usize) -> Option<$t> {
            let end = off.checked_add($n)?;
            let raw: [u8; $n] = self.data.get(off..end)?.try_into().ok()?;
            Some(if self.big_endian { <$t>::from_be_bytes(raw) } else { <$t>::from_le_bytes(raw) })
        }
    };
}

impl<'a> Bytes<'a> {
    pub fn new(data: &'a [u8], big_endian: bool) -> Self {
        Bytes { data, big_endian }
    }

    read_fn!(u16, u16, 2);
    read_fn!(i16, i16, 2);
    read_fn!(u32, u32, 4);
    read_fn!(i32, i32, 4);
    read_fn!(u64, u64, 8);
    read_fn!(i64, i64, 8);
    read_fn!(f32, f32, 4);
    read_fn!(f64, f64, 8);

    #[inline]
    pub fn u8(&self, off: usize) -> Option<u8> {
        self.data.get(off).copied()
    }

    /// Reads a pointer of the file's pointer size (4 or 8 bytes).
    #[inline]
    pub fn ptr(&self, off: usize, ptr_size: usize) -> Option<u64> {
        if ptr_size == 4 {
            self.u32(off).map(u64::from)
        } else {
            self.u64(off)
        }
    }

    /// Reads an integer of `size` bytes (1, 2, 4 or 8).
    pub fn int(&self, off: usize, size: usize, signed: bool) -> Option<i64> {
        Some(match (size, signed) {
            (1, false) => self.u8(off)? as i64,
            (1, true) => self.u8(off)? as i8 as i64,
            (2, false) => self.u16(off)? as i64,
            (2, true) => self.i16(off)? as i64,
            (4, false) => self.u32(off)? as i64,
            (4, true) => self.i32(off)? as i64,
            (8, false) => self.u64(off)? as i64,
            (8, true) => self.i64(off)?,
            _ => return None,
        })
    }
}
