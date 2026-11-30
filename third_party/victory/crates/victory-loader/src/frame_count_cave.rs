//! (El1xr, physdetach #470) The 90-frame timeout of `VICTORY_SIM_FRAME_COUNTS`.
//!
//! game_scarlett_master.exe 1.0.2.1, image offsets, read statically
//! (physdetach r3, dev/re_30fps.md): +0x31b2489 loads the game timer's frame
//! counter (+0xabbef44), subtracts a stamp (`[rsi+0x214]`) and compares with
//! 90 frames (3 s at 30) in a one-byte immediate (`cmp eax, 5ah`), so the
//! count cannot grow past 127 in place. Here the 21 bytes from +0x31b2489
//! (load, subtract, compare, `jb`) are copied into `int3` padding at
//! +0x55e6b16 (43 bytes after a `ret` at +0x55e6b14) with a four-byte
//! compare, then a jump back to +0x31b249e; the load at +0x31b2489 becomes a
//! jump there. The jump is written with one aligned 8-byte store (+0x31b2488,
//! its first and last two bytes kept), so a thread running the site sees the
//! old load or the jump, never half of each; a thread past the load still
//! finds the title's `sub` at +0x31b248f. Every byte is compared first. At 30
//! (or the switch off) the title's bytes go back; the padding keeps the code,
//! which nothing then reaches.

use crate::frame_counts::{Count, scaled};

/// The site: the frame counter's load and what follows up to the reset call.
pub const SITE: usize = 0x31b2489;
/// The site's 21 bytes: `mov eax, [rip+7a0cab5h]`, `sub eax, [rsi+214h]`,
/// `cmp eax, 5ah`, `jb +0x31b23e5`.
pub const SITE_BYTES: [u8; 21] = [
    0x8b, 0x05, 0xb5, 0xca, 0xa0, 0x07, 0x2b, 0x86, 0x14, 0x02, 0x00, 0x00, 0x83, 0xf8, 0x5a, 0x0f,
    0x82, 0x47, 0xff, 0xff, 0xff,
];
/// Where the site goes on (the reset call).
pub const BACK: usize = SITE + SITE_BYTES.len();
/// The `jb`'s target.
pub const BELOW: usize = 0x31b23e5;
/// The frame counter the load reads.
pub const FRAMES: usize = 0xabbef44;
/// The padding the code goes into.
pub const CAVE: usize = 0x55e6b16;
/// The padding's length from [`CAVE`].
pub const CAVE_LEN: usize = 42;
/// The count at 30.
pub const TITLE: u32 = 90;

/// The count as a [`Count`] (a four-byte immediate in the cave).
pub const COUNT: Count = Count {
    at: 0,
    before: &[],
    wide: true,
    title: TITLE,
};

fn rel(to: usize, next: usize) -> [u8; 4] {
    ((to as i64 - next as i64) as i32).to_le_bytes()
}

/// Offset of the compare's immediate in [`cave_code`].
pub const COUNT_AT: usize = 13;

/// The code at [`CAVE`] for `count` frames.
pub fn cave_code(count: u32) -> Vec<u8> {
    let mut c = vec![0x8b, 0x05]; // mov eax, [rip+frames]
    c.extend(rel(FRAMES, CAVE + 6));
    c.extend(&SITE_BYTES[6..12]); // sub eax, [rsi+214h]
    c.push(0x3d); // cmp eax, count
    c.extend(count.to_le_bytes());
    c.extend([0x0f, 0x82]); // jb below
    c.extend(rel(BELOW, CAVE + c.len() + 4));
    c.push(0xe9); // jmp back
    c.extend(rel(BACK, CAVE + c.len() + 4));
    c
}

/// The aligned 8 bytes holding the site's load, with the jump to the cave in
/// place of its first five bytes (`old` are the 8 bytes as they are).
pub fn jump_word(old: [u8; 8]) -> [u8; 8] {
    let start = SITE & !7;
    let off = SITE - start;
    let mut w = old;
    w[off] = 0xe9;
    w[off + 1..off + 5].copy_from_slice(&rel(CAVE, SITE + 5));
    w
}

/// What became of the site.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Done {
    /// The cave runs with this count.
    Set(u32),
    /// The title's bytes are back.
    Title,
    /// The bytes are neither the title's nor ours: left alone.
    Differs,
    Failed(&'static str),
}

/// Makes the site count `rate`'s frames (the title's bytes at 30).
///
/// # Safety
/// The title's image of `size` bytes is mapped at `base`.
#[cfg(windows)]
pub unsafe fn write(base: usize, size: usize, rate: u32) -> Done {
    use windows_sys::Win32::System::Diagnostics::Debug::FlushInstructionCache;
    use windows_sys::Win32::System::Memory::{PAGE_EXECUTE_READWRITE, VirtualProtect};
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    if CAVE + CAVE_LEN > size || BACK > size {
        return Done::Failed("outside the image");
    }
    let start = SITE & !7;
    let off = SITE - start;
    // SAFETY: inside the mapped image (checked above).
    let (site, cave, word) = unsafe {
        (
            std::slice::from_raw_parts((base + SITE) as *const u8, SITE_BYTES.len()),
            std::slice::from_raw_parts_mut((base + CAVE) as *mut u8, CAVE_LEN),
            ((base + start) as *const u64).read_volatile().to_le_bytes(),
        )
    };
    let title_site = site == SITE_BYTES;
    let ours_site =
        word[off..off + 5] == jump_word(word)[off..off + 5] && site[5..] == SITE_BYTES[5..];
    let code = cave_code(TITLE);
    let n = code.len();
    let blank = cave.iter().all(|b| *b == 0xcc);
    let ours_cave = cave[..COUNT_AT] == code[..COUNT_AT]
        && cave[COUNT_AT + 4..n] == code[COUNT_AT + 4..]
        && cave[n..].iter().all(|b| *b == 0xcc);
    if !(title_site || ours_site) || !(blank || ours_cave) {
        return Done::Differs;
    }
    let protect = |at: usize, len: usize, f: &mut dyn FnMut()| -> bool {
        let mut old = 0;
        // SAFETY: bytes of the mapped image, made writable for `f` and put back.
        unsafe {
            if VirtualProtect(at as *const _, len, PAGE_EXECUTE_READWRITE, &mut old) == 0 {
                return false;
            }
            f();
            VirtualProtect(at as *const _, len, old, &mut old);
            FlushInstructionCache(GetCurrentProcess(), at as *const _, len);
        }
        true
    };
    let Some(count) = scaled(&COUNT, rate).filter(|_| rate != 30) else {
        if title_site {
            return Done::Title;
        }
        let mut back = word;
        back[off..off + 5].copy_from_slice(&SITE_BYTES[..5]);
        // SAFETY: the aligned word holding the site's load.
        let ok = protect(base + start, 8, &mut || unsafe {
            ((base + start) as *mut u64).write_volatile(u64::from_le_bytes(back))
        });
        return if ok {
            Done::Title
        } else {
            Done::Failed("Windows would not make it writable")
        };
    };
    let new = cave_code(count);
    // The cave first (nothing runs it until the jump), or only its count.
    let ok = protect(base + CAVE, n, &mut || {
        if blank {
            cave[..n].copy_from_slice(&new);
        } else {
            // SAFETY: the compare's four-byte immediate.
            unsafe { ((base + CAVE + COUNT_AT) as *mut u32).write_unaligned(count) };
        }
    });
    if !ok {
        return Done::Failed("Windows would not make it writable");
    }
    if title_site {
        let jump = jump_word(word);
        // SAFETY: the aligned word holding the site's load.
        let ok = protect(base + start, 8, &mut || unsafe {
            ((base + start) as *mut u64).write_volatile(u64::from_le_bytes(jump))
        });
        if !ok {
            return Done::Failed("Windows would not make it writable");
        }
    }
    Done::Set(count)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The site's bytes read the frame counter and branch where the title's do.
    #[test]
    fn the_site_is_the_frame_count_compare() {
        let disp = i32::from_le_bytes(SITE_BYTES[2..6].try_into().unwrap());
        assert_eq!(SITE as i64 + 6 + i64::from(disp), FRAMES as i64);
        assert_eq!(SITE_BYTES[14], TITLE as u8);
        let jb = i32::from_le_bytes(SITE_BYTES[17..21].try_into().unwrap());
        assert_eq!(BACK as i64 + i64::from(jb), BELOW as i64);
    }

    /// The cave's code: same load and branches from the cave's place, a
    /// four-byte count, and it fits the padding.
    #[test]
    fn the_cave_code() {
        let c = cave_code(180);
        assert!(c.len() <= CAVE_LEN, "{}", c.len());
        let at = |i: usize| i32::from_le_bytes(c[i..i + 4].try_into().unwrap()) as i64;
        assert_eq!(CAVE as i64 + 6 + at(2), FRAMES as i64);
        assert_eq!(&c[6..12], &SITE_BYTES[6..12]);
        assert_eq!(c[12], 0x3d);
        assert_eq!(
            u32::from_le_bytes(c[COUNT_AT..COUNT_AT + 4].try_into().unwrap()),
            180
        );
        assert_eq!(CAVE as i64 + 23 + at(19), BELOW as i64);
        assert_eq!(c[23], 0xe9);
        assert_eq!(CAVE as i64 + 28 + at(24), BACK as i64);
        assert_eq!(scaled(&COUNT, 60), Some(180));
        assert_eq!(scaled(&COUNT, 120), Some(360));
    }

    /// The jump replaces only the load's first five bytes of its aligned word.
    #[test]
    fn the_jump_word() {
        let old = [0x07, 0x8b, 0x05, 0xb5, 0xca, 0xa0, 0x07, 0x2b];
        let w = jump_word(old);
        let off = SITE & 7;
        assert_eq!(off, 1);
        assert_eq!(w[0], old[0]);
        assert_eq!(&w[6..], &old[6..]);
        assert_eq!(w[1], 0xe9);
        assert_eq!(
            SITE as i64 + 5 + i32::from_le_bytes(w[2..6].try_into().unwrap()) as i64,
            CAVE as i64
        );
    }

    /// Run in memory of our own laid out as the title's: the site and the
    /// padding at their image offsets, the frame counter and stamp ours; the
    /// code at the site branches below while fewer frames than the count
    /// have passed, else goes on; 60 asked counts 180, 30 puts it back.
    #[cfg(windows)]
    #[test]
    fn the_cave_counts_the_scaled_frames() {
        use windows_sys::Win32::System::Memory::{
            MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_EXECUTE_READWRITE, VirtualAlloc, VirtualFree,
        };
        const SIZE: usize = FRAMES + 0x1000;
        // SAFETY: fresh memory of our own, run inside it.
        unsafe {
            let place = VirtualAlloc(
                std::ptr::null(),
                SIZE,
                MEM_COMMIT | MEM_RESERVE,
                PAGE_EXECUTE_READWRITE,
            ) as *mut u8;
            assert!(!place.is_null());
            let base = place as usize;
            // A caller at BELOW-2 .. : `rsi` = stamp block, then the site.
            // BELOW: mov eax, 1 ; ret.   BACK: mov eax, 2 ; ret.
            std::ptr::copy_nonoverlapping([0xb8, 1, 0, 0, 0, 0xc3].as_ptr(), place.add(BELOW), 6);
            std::ptr::copy_nonoverlapping([0xb8, 2, 0, 0, 0, 0xc3].as_ptr(), place.add(BACK), 6);
            std::ptr::copy_nonoverlapping(SITE_BYTES.as_ptr(), place.add(SITE), SITE_BYTES.len());
            *place.add(SITE - 1) = 0x07;
            std::ptr::write_bytes(place.add(CAVE - 1), 0xcc, CAVE_LEN + 1);
            // The entry: push rsi ; mov rsi, rcx ; call site ; pop rsi ; ret
            let entry = 0x1000;
            let call = rel(SITE, base + entry + 9 - base);
            let mut e = vec![0x56, 0x48, 0x89, 0xce, 0xe8];
            e.extend(call);
            e.extend([0x5e, 0xc3]);
            std::ptr::copy_nonoverlapping(e.as_ptr(), place.add(entry), e.len());
            let run: extern "system" fn(*const u8) -> u32 = std::mem::transmute(place.add(entry));
            let mut stamps = vec![0u8; 0x300];
            let block = stamps.as_mut_ptr();
            let set = |frames: u32, stamp: u32| {
                (place.add(FRAMES) as *mut u32).write(frames);
                (block.add(0x214) as *mut u32).write(stamp);
            };
            set(1089, 1000);
            assert_eq!(run(block), 1, "89 frames: below the title's 90");
            set(1100, 1000);
            assert_eq!(run(block), 2, "100 frames: past the title's 90");
            assert_eq!(write(base, SIZE, 60), Done::Set(180));
            assert_eq!(run(block), 1, "100 frames: below 180 at 60");
            set(1181, 1000);
            assert_eq!(run(block), 2, "181 frames: past 180");
            assert_eq!(write(base, SIZE, 45), Done::Set(135));
            set(1130, 1000);
            assert_eq!(run(block), 1);
            assert_eq!(write(base, SIZE, 30), Done::Title);
            assert_eq!(
                std::slice::from_raw_parts(place.add(SITE), SITE_BYTES.len()),
                &SITE_BYTES[..]
            );
            assert_eq!(
                run(block),
                2,
                "130 frames: past the title's 90 again"
            );
            // Other bytes at the site: left alone.
            *place.add(SITE + 7) ^= 1;
            assert_eq!(write(base, SIZE, 60), Done::Differs);
            VirtualFree(place.cast(), 0, MEM_RELEASE);
        }
    }
}
