thread_local! {
    /// (resource, before, after), in order.
    pub(crate) static ISSUED: std::cell::RefCell<Vec<(usize, u32, u32)>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// The transitions built on this thread since the last call.
pub(crate) fn issued() -> Vec<(usize, u32, u32)> {
    ISSUED.with(|l| std::mem::take(&mut *l.borrow_mut()))
}

/// Replays transitions in order from the states in `states` (resources
/// not in it are not checked), by the debug layer's rule: each
/// barrier's before-state is the resource's current one. The first
/// that is not, else the states after.
pub(crate) fn replay(
    issued: &[(usize, u32, u32)],
    states: &mut std::collections::HashMap<usize, u32>,
) -> Result<(), String> {
    for (k, &(resource, before, after)) in issued.iter().enumerate() {
        if let Some(state) = states.get_mut(&resource) {
            if *state != before {
                return Err(format!(
                    "barrier {k} on {resource:#x}: before {before:#x}, but the resource is in {state:#x}"
                ));
            }
            *state = after;
        }
    }
    Ok(())
}
