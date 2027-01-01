//! Follows what Copilot writes down about a session, without importing it.

use std::{ops::ControlFlow, sync::atomic::AtomicBool};

use sepulkit_core::{agent::Entry, id::SessionId};
use serde::{Deserialize, Serialize};

use crate::{
    ImportError, Importer, Models, Progress,
    convert::{Converter, State},
    copilot::Listed,
    import::{Pace, VERSION, WithoutImages, read_all},
    journal::{Bookmark, Journal, Lines},
};

/// How far somebody has read a log. They can save it, and go on from there with
/// [`Importer::log`](crate::Importer::log).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LogPlace {
    version: u32,
    bookmark: Bookmark,
    state: State,
}

/// The log of a session from a place on, as records of Sepulkit.
///
/// They're the same ones that an [import](crate::Importer::import) saves, with the same IDs. Only the images
/// are missing, and what's only there because nobody knows yet how it goes on.
pub struct Log {
    importer: Importer,
    name: String,
    lines: Lines,
    converter: Converter<'static>,
    is_from_start: bool,
}

/// Without any, they're only missing where a record says something about a model.
static NO_MODELS: Models = Models(Vec::new());

impl Log {
    pub(crate) fn open(
        importer: Importer,
        listed: &Listed,
        place: Option<LogPlace>,
    ) -> Result<Self, ImportError> {
        let journal = Journal::find(&listed.place)?;
        let place = place.filter(|place| place.version == VERSION);
        let found = match place {
            Some(place) => Lines::from(journal.clone(), &place.bookmark)?.zip(Some(place.state)),
            None => None,
        };
        let is_from_start = found.is_none();
        let (lines, state) = found.unwrap_or_else(|| (Lines::new(journal), State::default()));
        let folder = listed.folder.to_string_lossy();
        Ok(Self {
            importer,
            name: listed.name.clone(),
            lines: lines.without_images(),
            converter: Converter::new(state, &listed.name, &folder, &NO_MODELS),
            is_from_start,
        })
    }

    /// Whether everything comes. If somebody has read this log before, they have to forget that, because their
    /// place isn't there any more. Usually that's because the user has gone back to an earlier prompt.
    pub fn is_from_start(&self) -> bool {
        self.is_from_start
    }

    /// Reads everything that's there by now. `take` gets each record, and the sub-agent if it's from the
    /// conversation with one.
    ///
    /// `is_urgent` and `watch` are the same as for an import: until somebody waits for it, this rests half of the
    /// time, and about ten times per second, `watch` can stop it. If Sepulkit has ended several times while it was
    /// reading this log, it doesn't try that again.
    pub fn read(
        &mut self,
        is_urgent: &AtomicBool,
        mut watch: impl FnMut(Progress) -> ControlFlow<()>,
        mut take: impl FnMut(Option<SessionId>, Entry),
    ) -> Result<(), ImportError> {
        let attempt = self.importer.attempt(&self.name, false);
        let _attempt = attempt.ok_or(ImportError::TooManyAttempts)?;
        let mut pace = Pace::new(is_urgent, &mut watch);
        let mut output = WithoutImages(|agent, entry| {
            take(agent, entry);
            Ok(())
        });
        read_all(&mut self.lines, &mut self.converter, &mut output, &mut pace)
    }

    pub fn place(&self) -> LogPlace {
        LogPlace {
            version: VERSION,
            bookmark: self.lines.bookmark(),
            state: self.converter.state.clone(),
        }
    }
}
