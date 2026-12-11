//! macOS placeholder for disposable process ownership. Disposable verification
//! is ported with the live probe; until then nothing is ever spawned here.
use anyhow::Result;
use std::process::Command;

pub(super) struct Child {
    pid: u32,
}
impl Child {
    pub fn spawn(_command: &Command) -> Result<Self> {
        Err(crate::platform::unsupported("Owned disposable processes"))
    }
    pub fn id(&self) -> u32 {
        self.pid
    }
    #[cfg(test)]
    pub fn terminate_process_only(&self) -> Result<()> {
        Err(crate::platform::unsupported("Owned disposable processes"))
    }
    pub fn try_wait(&self) -> Result<Option<u32>> {
        Err(crate::platform::unsupported("Owned disposable processes"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn spawning_is_refused_until_ported() {
        assert!(Child::spawn(&Command::new("/usr/bin/true")).is_err());
    }
}
