//! Nothing can be locked in here yet. So every command asks where the user doesn't trust the folder.

use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

use sepulkit_core::tool::Workplace;

use super::Interpreter;
use crate::{
    process::Stop,
    trust::{CurrentSettings, ForStrangers},
};

#[derive(Default)]
pub struct Locks;

impl Locks {
    pub fn new(_: Option<ForStrangers>, _: Arc<CurrentSettings>) -> Self {
        Self
    }

    pub fn are_on(&self) -> bool {
        false
    }

    pub fn can(&self, _: &Path) -> bool {
        false
    }

    pub fn temporary(&self, _: &Workplace) -> Option<PathBuf> {
        None
    }

    pub fn temporary_in(&self, _: &Path) -> Option<PathBuf> {
        None
    }

    pub(super) fn shell_for(
        &self,
        _: &Interpreter,
        _: &Workplace,
        _: &[PathBuf],
        _: &Stop,
        _: &mut dyn FnMut(&str),
    ) -> Result<(Arc<Interpreter>, bool), String> {
        Err("Commands can't be locked in here.".into())
    }

    pub fn clean(&self) {}
}
