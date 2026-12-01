//! (auditfix #506) `GetProcAddress` on one of the title's own images (`NULL` is the main
//! one). The loader mapped those images itself and never registered them with the host's
//! loader, so the host finds nothing in them and the title gets NULL for its own exports.
//! A miss is said once per name in both modes (`GetProcAddress on a title image`);
//! `VICTORY_TITLE_GETPROC=1` (restart; off: as before) looks the name or ordinal up in the
//! mapped image's export directory.

use std::ffi::CStr;

/// `VICTORY_TITLE_GETPROC=1`.
pub(crate) fn on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_TITLE_GETPROC").is_some_and(|v| v == "1"))
}

/// What a title looks up: a name, or an ordinal (below 0x10000).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Wanted<'a> {
    Name(&'a [u8]),
    Ordinal(u16),
}

/// The address of `wanted` in the image mapped at `base`; `None` if it has no such export or
/// the export forwards to another module.
///
/// # Safety
/// `base` is a mapped PE32+ image, its headers and export directory readable.
pub(crate) unsafe fn find(base: usize, wanted: Wanted<'_>) -> Option<usize> {
    let u16_at = |at: usize| -> u16 { unsafe { (at as *const u16).read_unaligned() } };
    let u32_at = |at: usize| -> u32 { unsafe { (at as *const u32).read_unaligned() } };
    if u16_at(base) != 0x5a4d {
        return None;
    }
    let nt = base + u32_at(base + 0x3c) as usize;
    if u32_at(nt) != 0x4550 {
        return None;
    }
    let opt = nt + 24;
    if u16_at(opt) != 0x20b || u32_at(opt + 108) == 0 {
        return None;
    }
    let (dir_rva, dir_size) = (u32_at(opt + 112) as usize, u32_at(opt + 116) as usize);
    if dir_rva == 0 || dir_size == 0 {
        return None;
    }
    let dir = base + dir_rva;
    let ordinal_base = u32_at(dir + 16);
    let functions = u32_at(dir + 20) as usize;
    let names = u32_at(dir + 24) as usize;
    let (at_functions, at_names, at_ordinals) =
        (base + u32_at(dir + 28) as usize, base + u32_at(dir + 32) as usize, base + u32_at(dir + 36) as usize);
    let index = match wanted {
        Wanted::Ordinal(ordinal) => (u32::from(ordinal)).checked_sub(ordinal_base)? as usize,
        Wanted::Name(name) => {
            let i = (0..names).find(|&i| {
                let at = base + u32_at(at_names + 4 * i) as usize;
                // SAFETY: an export name in the mapped image, NUL-terminated.
                unsafe { CStr::from_ptr(at as *const _) }.to_bytes() == name
            })?;
            usize::from(u16_at(at_ordinals + 2 * i))
        }
    };
    if index >= functions {
        return None;
    }
    let rva = u32_at(at_functions + 4 * index) as usize;
    // Zero: an unused slot; inside the directory: a forwarder string.
    if rva == 0 || (dir_rva..dir_rva + dir_size).contains(&rva) {
        return None;
    }
    Some(base + rva)
}

/// A host miss on a title image, said once per name.
pub(crate) fn missed(base: usize, wanted: Wanted<'_>, found: bool) {
    static SEEN: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());
    let what = match wanted {
        Wanted::Name(n) => String::from_utf8_lossy(n).into_owned(),
        Wanted::Ordinal(o) => format!("#{o}"),
    };
    let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    if seen.len() < 64 && !seen.contains(&what) {
        tracing::warn!(
            base = %format_args!("{base:#x}"),
            name = %what,
            in_image = found,
            "GetProcAddress on a title image found nothing on the host (VICTORY_TITLE_GETPROC={})",
            u8::from(on())
        );
        seen.push(what);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A mapped PE32+ image with exports `alpha` (ordinal 5), `beta` (ordinal 6) and a
    /// forwarder `gamma` (ordinal 7).
    fn image() -> Vec<u64> {
        let mut b = vec![0u8; 0x2000];
        let put32 = |b: &mut Vec<u8>, at: usize, v: u32| b[at..at + 4].copy_from_slice(&v.to_le_bytes());
        let put16 = |b: &mut Vec<u8>, at: usize, v: u16| b[at..at + 2].copy_from_slice(&v.to_le_bytes());
        put16(&mut b, 0, 0x5a4d);
        put32(&mut b, 0x3c, 0x80);
        put32(&mut b, 0x80, 0x4550);
        let opt = 0x80 + 24;
        put16(&mut b, opt, 0x20b);
        put32(&mut b, opt + 108, 16);
        let dir = 0x1000;
        put32(&mut b, opt + 112, dir as u32);
        put32(&mut b, opt + 116, 0x200);
        put32(&mut b, dir + 16, 5);
        put32(&mut b, dir + 20, 3);
        put32(&mut b, dir + 24, 3);
        put32(&mut b, dir + 28, 0x1040);
        put32(&mut b, dir + 32, 0x1060);
        put32(&mut b, dir + 36, 0x1080);
        put32(&mut b, 0x1040, 0x500);
        put32(&mut b, 0x1044, 0x600);
        put32(&mut b, 0x1048, 0x1100);
        for (i, (name, at, ord)) in [("alpha", 0x10a0usize, 0u16), ("beta", 0x10b0, 1), ("gamma", 0x10c0, 2)].into_iter().enumerate() {
            put32(&mut b, 0x1060 + 4 * i, at as u32);
            b[at..at + name.len()].copy_from_slice(name.as_bytes());
            put16(&mut b, 0x1080 + 2 * i, ord);
        }
        b[0x1100..0x110b].copy_from_slice(b"other.alpha");
        b.chunks(8).map(|c| u64::from_le_bytes(c.try_into().unwrap())).collect()
    }

    #[test]
    fn a_title_image_gives_its_own_exports() {
        let img = image();
        let base = img.as_ptr() as usize;
        let find = |w| unsafe { find(base, w) };
        assert_eq!(find(Wanted::Name(b"alpha")), Some(base + 0x500));
        assert_eq!(find(Wanted::Name(b"beta")), Some(base + 0x600));
        assert_eq!(find(Wanted::Ordinal(6)), Some(base + 0x600));
        assert_eq!(find(Wanted::Name(b"gamma")), None, "a forwarder");
        assert_eq!(find(Wanted::Name(b"delta")), None);
        assert_eq!(find(Wanted::Ordinal(4)), None);
        assert_eq!(find(Wanted::Ordinal(8)), None);
        let not_pe = vec![0u64; 64];
        assert_eq!(unsafe { super::find(not_pe.as_ptr() as usize, Wanted::Ordinal(5)) }, None);
    }
}
