//! (`VICTORY_ALIAS_CAST=1`, `crate::texture::alias_cast`) A placed
//! `R9G9B9E5_SHAREDEXP` texture takes as its host copy the castable host
//! texture of the `R32_UINT` / `R32_SINT` target at its memory, so the two
//! are one texture on the host as on the console and no alias copy is made.

use std::sync::Arc;

use super::{HostTexture, Resource, alias_of, hosted, pc_format, resource};
use crate::object::This;
use crate::texture::alias_cast;

/// For placed texture `this` (`r`), before its lock is taken: makes the
/// host copy of the target at its memory if it has none yet, so
/// [`source`] finds it. In batch 10 every placed `R9G9B9E5_SHAREDEXP`
/// texture (59) came before its target's host copy and kept its own.
/// The target is `R32_*`, so this does not recurse.
pub(super) fn make_target(this: This, r: &Resource) {
    const RGB9E5: u32 = 67;
    if pc_format(r.desc.format) != RGB9E5 || r.desc.sample_count > 1 {
        return;
    }
    let Some(held) = alias_of(this) else {
        return;
    };
    let target = held.get();
    if target != this && pc_format(resource(target).desc.format) != RGB9E5 {
        drop(hosted(target, true));
    }
}

/// For placed texture `this` (`r`), whose host copy is about to be made: the
/// host copy of the target at its memory, if that target is the same size,
/// levels and layers, its host copy is castable, and placed views read it in
/// `R9G9B9E5_SHAREDEXP`. The target's lock is only tried (the caller holds
/// `this`'s): when another thread holds it the placed texture gets its own
/// copy, as before.
pub(super) fn source(this: This, r: &Resource) -> Option<Arc<HostTexture>> {
    use alias_cast::Refused as R;
    const RGB9E5: u32 = 67;
    if pc_format(r.desc.format) != RGB9E5 || r.desc.sample_count > 1 {
        return None;
    }
    let refused = |why: R| {
        alias_cast::note_refused(why);
        None
    };
    let Some(held) = alias_of(this) else {
        return refused(R::NoTarget);
    };
    let o = resource(held.get());
    let same = o.desc.dimension == r.desc.dimension
        && o.desc.width == r.desc.width
        && o.desc.height == r.desc.height
        && o.desc.mip_levels == r.desc.mip_levels
        && o.desc.depth_or_array_size == r.desc.depth_or_array_size;
    if !same {
        return refused(R::Shape);
    }
    let Ok(made) = o.host.made.try_lock() else {
        return refused(R::Busy);
    };
    let Some((copy, twin)) = made.as_ref() else {
        return refused(R::TargetNotMade);
    };
    if twin.is_some() {
        return refused(R::Twin);
    }
    if copy.tiled.is_some() {
        return refused(R::Tiled);
    }
    // SAFETY: a live resource.
    let own = unsafe { copy.texture.GetDesc() }.Format.0 as u32;
    if !alias_cast::casts(&copy.texture, own, RGB9E5) {
        return refused(R::NotCastable);
    }
    Some(Arc::clone(copy))
}
