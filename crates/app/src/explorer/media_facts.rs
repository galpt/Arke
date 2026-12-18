//! What a picture or a video is by its content, and whether a video has sound
//! (`arke_core::media_probe`), as the preview's details and "Rename by order" show them.

use std::path::Path;

use arke_core::media_probe::{self, Format};
use arke_core::{Entry, Fs};
use rust_i18n::t;

/// What was read of one file.
#[derive(Clone, Copy, Debug)]
pub(crate) struct MediaFacts {
    format: &'static Format,
    /// `None`: not a video, or one whose tracks cannot be listed.
    sound: Option<bool>,
    /// The name has an extension files of this format do not.
    misnamed: bool,
}

impl MediaFacts {
    /// Reads `entry` at `path`; `None` for what is not a picture or a video known here, and for
    /// what would have to be downloaded or unpacked. Background thread.
    pub(super) fn read(fs: &dyn Fs, path: &Path, entry: &Entry) -> Option<Self> {
        if entry.is_dir_like()
            || entry.size == 0
            || entry.is_cloud_placeholder()
            || arke_core::site::off_disk(path)
        {
            return None;
        }
        let extension = entry.extension();
        let head = fs.read_head(path, media_probe::HEAD_LEN).ok()?;
        let format = media_probe::identify(&head, extension)?;
        let sound = if format.is_video() {
            let mut file = fs.open(path).ok()?;
            media_probe::has_audio(format, &mut file)
        } else {
            None
        };
        Some(Self {
            format,
            sound,
            misnamed: !extension.is_empty() && !format.has_extension(extension),
        })
    }

    /// "PNG"; "PNG, not .jpg" for a file whose name says something else (`name`).
    pub(super) fn format_text(self, entry: &Entry) -> String {
        if self.misnamed {
            let (format, extension) = (self.format.name(), entry.extension());
            t!("ordering.misnamed", format = format, ext = extension).into_owned()
        } else {
            self.format.name().to_owned()
        }
    }

    /// Whether its name says it is something else.
    pub(super) const fn misnamed(self) -> bool {
        self.misnamed
    }

    /// Whether a video has sound; `None` when that is not known, and for a picture.
    pub(super) const fn has_sound(self) -> Option<bool> {
        self.sound
    }

    /// Whether a video has sound, in words; `None` for a picture.
    pub(super) fn sound_text(self) -> Option<String> {
        self.format.is_video().then(|| {
            match self.sound {
                Some(true) => t!("ordering.sound"),
                Some(false) => t!("ordering.no_sound"),
                None => t!("ordering.sound_unknown"),
            }
            .into_owned()
        })
    }
}
