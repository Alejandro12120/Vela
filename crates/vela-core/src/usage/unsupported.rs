//! Platforms without a process reader report an error.

use std::io;

use super::Raw;

pub(crate) struct Probe;

impl Probe {
    pub(crate) fn new() -> Self {
        Self
    }
}

impl super::Probe for Probe {
    fn refresh(&mut self) -> io::Result<()> {
        Err(io::Error::from(io::ErrorKind::Unsupported))
    }

    fn current_pid(&self) -> u32 {
        std::process::id()
    }

    fn read(&self, _pid: u32) -> Option<Raw> {
        None
    }

    fn children(&self, _pid: u32) -> Vec<u32> {
        Vec::new()
    }
}
