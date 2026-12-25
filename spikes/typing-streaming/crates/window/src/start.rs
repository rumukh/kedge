//! Does what it can on other threads while GPUI starts. That keeps the UI thread busy for a few
//! hundred milliseconds, most of them in the graphics driver.

#![allow(unsafe_code)]

use std::thread::{JoinHandle, spawn};

use windows::Win32::Graphics::DirectWrite::{
    DWRITE_FACTORY_TYPE_SHARED, DWriteCreateFactory, IDWriteFactory5,
};

use crate::{
    Options,
    content::{self, Row},
};

/// What [`crate::open_prepared`] needs.
pub struct Prepared {
    pub(crate) rows: JoinHandle<Vec<Row>>,
}

/// Call this on the main thread, after creating GPUI's application and before running it. Any
/// earlier and GPUI waits for the fonts, too.
pub fn prepare(options: &Options) -> Prepared {
    options.priority.apply();
    spawn(read_fonts);
    let count = options.rows;
    Prepared {
        rows: spawn(move || content::rows(count)),
    }
}

/// To find out which fonts exist, gpui-kit also asks for one that can't. GPUI then has Windows
/// read all fonts again, on the UI thread. This is much faster the second time.
fn read_fonts() {
    // SAFETY: the pointer is valid during the call. The shared factory may be used on any thread.
    let read = unsafe {
        DWriteCreateFactory::<IDWriteFactory5>(DWRITE_FACTORY_TYPE_SHARED)
            .and_then(|factory| factory.GetSystemFontCollection(false, &mut None, true))
    };
    if let Err(error) = read {
        eprintln!("can't read the fonts early: {error}");
    }
}
