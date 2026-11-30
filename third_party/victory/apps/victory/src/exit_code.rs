//! (auditfix #506) `VICTORY_TITLE_EXIT_CODE=1`: the process ends with the title's own exit
//! code when its main thread returns, so gpud and the wrappers can tell a failed title from
//! a clean end. Off (as before): 0 whatever the title returned, 1 when the run failed.

pub(crate) fn on() -> bool {
    std::env::var_os("VICTORY_TITLE_EXIT_CODE").is_some_and(|v| v == "1")
}

/// The process's exit code for a run's result (`title`: take the title's code).
pub(crate) fn code(result: &anyhow::Result<u32>, title: bool) -> i32 {
    match result {
        Err(_) => 1,
        Ok(code) if title => *code as i32,
        Ok(_) => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_title_code_is_kept_only_with_the_switch() {
        assert_eq!(code(&Ok(3), false), 0);
        assert_eq!(code(&Ok(3), true), 3);
        assert_eq!(code(&Ok(0xC000_0005), true), 0xC000_0005_u32 as i32);
        assert_eq!(code(&Ok(0), true), 0);
        assert_eq!(code(&Err(anyhow::anyhow!("no")), true), 1);
        assert_eq!(code(&Err(anyhow::anyhow!("no")), false), 1);
    }
}
