//! Audio and video on slides, and the show's soundtrack.
//!
//! A clip on a slide is an ordinary picture element (its poster frame, so every
//! renderer and exporter already draws it) whose `effects.media` names a
//! [`MediaAsset`] held by the document. The asset carries the original file
//! bytes, so a saved deck never depends on the file the clip came from.

use crate::{fnv1a64, ImageAsset, PresentationDocument, PresentationSession, SlideElement};
use loom_package::manifest::{Checksum, ManifestEntry, MimeType};
use loom_package::zip::{self, PackageArchive};
use std::sync::Arc;

/// Largest accepted audio or video file.
pub const MAX_MEDIA_BYTES: usize = 256 * 1024 * 1024;

// Longest times a deck file may ask for; larger stored values are cut to these.
const MAX_NARRATION_MS: u32 = 60 * 60 * 1000;
const MAX_BUILD_MS: u32 = 60 * 1000;

/// Accepted extensions with their media type; the type's first part is the kind.
const TYPES: &[(&str, &str)] = &[
    ("mp3", "audio/mpeg"),
    ("m4a", "audio/mp4"),
    ("wav", "audio/wav"),
    ("aac", "audio/aac"),
    ("ogg", "audio/ogg"),
    ("flac", "audio/flac"),
    ("wma", "audio/x-ms-wma"),
    ("mp4", "video/mp4"),
    ("m4v", "video/mp4"),
    ("mov", "video/quicktime"),
    ("webm", "video/webm"),
    ("mkv", "video/x-matroska"),
    ("avi", "video/x-msvideo"),
    ("wmv", "video/x-ms-wmv"),
];

/// File extensions accepted for audio (`false`) or video (`true`).
pub fn extensions(video: bool) -> Vec<&'static str> {
    TYPES
        .iter()
        .filter(|(_, mime)| mime.starts_with("video/") == video)
        .map(|(ext, _)| *ext)
        .collect()
}

/// One embedded audio or video file.
#[derive(Debug, Clone)]
pub struct MediaAsset {
    /// `audio-<content hash>.<ext>` or `video-<content hash>.<ext>`.
    pub id: String,
    /// The source file name.
    pub name: String,
    pub bytes: Arc<Vec<u8>>,
}

// The id is a hash of the bytes.
impl PartialEq for MediaAsset {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
    }
}

impl MediaAsset {
    /// Checks the extension and size. The bytes are not decoded here.
    pub fn from_bytes(name: &str, bytes: Vec<u8>) -> Result<Self, String> {
        let id = Self::id_for(name, &bytes)?;
        Ok(Self {
            id,
            name: name.to_string(),
            bytes: Arc::new(bytes),
        })
    }

    /// The id that `from_bytes` gives a clip with this name and these bytes. It
    /// borrows the bytes, so a caller can check an id without copying the clip.
    pub fn id_for(name: &str, bytes: &[u8]) -> Result<String, String> {
        if bytes.is_empty() {
            return Err("the media file is empty".into());
        }
        if bytes.len() > MAX_MEDIA_BYTES {
            return Err(format!(
                "the media file is larger than {} MB",
                MAX_MEDIA_BYTES / (1024 * 1024)
            ));
        }
        let ext = name
            .rsplit_once('.')
            .map(|(_, ext)| ext.to_ascii_lowercase())
            .unwrap_or_default();
        let Some((ext, mime)) = TYPES.iter().find(|(known, _)| *known == ext) else {
            return Err(format!("'{name}' is not a supported audio or video file"));
        };
        let kind = mime.split('/').next().unwrap_or("audio");
        Ok(format!("{kind}-{:016x}.{ext}", fnv1a64(bytes)))
    }

    pub fn is_video(&self) -> bool {
        self.id.starts_with("video-")
    }

    pub fn extension(&self) -> &str {
        self.id.rsplit_once('.').map_or("", |(_, ext)| ext)
    }

    pub fn mime(&self) -> &'static str {
        TYPES
            .iter()
            .find(|(ext, _)| *ext == self.extension())
            .map_or("application/octet-stream", |(_, mime)| mime)
    }
}

/// The recorded voice-over of one slide, and how long the slide stayed up.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Narration {
    pub media: String,
    pub ms: u32,
}

impl PresentationDocument {
    /// The clip a slide element plays.
    pub fn media_for(&self, element: &SlideElement) -> Option<&MediaAsset> {
        self.media.get(element.effects.as_ref()?.media.as_ref()?)
    }

    /// Ids of every clip the deck still uses.
    pub fn used_media(&self) -> std::collections::BTreeSet<&str> {
        self.slides
            .iter()
            .flat_map(|slide| &slide.elements)
            .filter_map(|element| element.effects.as_ref()?.media.as_deref())
            .chain(self.soundtrack.as_deref())
            .chain(self.narrations.values().map(|n| n.media.as_str()))
            .collect()
    }
}

impl PresentationSession {
    /// Stores one slide of a recording, replacing any earlier take. The caller
    /// checkpoints once for the whole recording.
    pub fn record_narration(&mut self, slide_id: &str, media: MediaAsset, ms: u32) {
        let narration = Narration {
            media: media.id.clone(),
            ms,
        };
        self.document.media.insert(media.id.clone(), media);
        self.document
            .narrations
            .insert(slide_id.to_string(), narration);
    }

    pub fn clear_narrations(&mut self) {
        self.checkpoint();
        self.document.narrations.clear();
    }

    /// Places a clip on the active slide with its poster frame, as one
    /// undoable step. Returns the element id.
    pub fn insert_media(
        &mut self,
        media: MediaAsset,
        poster: ImageAsset,
    ) -> Result<String, String> {
        let element_id = self.insert_picture(poster)?;
        let slide = self.document.active_slide_mut().expect("insert_picture");
        if let Some(element) = slide.elements.iter_mut().find(|e| e.id == element_id) {
            element.effects.get_or_insert_with(Default::default).media = Some(media.id.clone());
        }
        self.document.media.insert(media.id.clone(), media);
        Ok(element_id)
    }

    /// Sets or removes the audio that plays through the whole show.
    pub fn set_soundtrack(&mut self, media: Option<MediaAsset>) {
        self.checkpoint();
        self.document.soundtrack = media.as_ref().map(|m| m.id.clone());
        if let Some(media) = media {
            self.document.media.insert(media.id.clone(), media);
        }
    }
}

fn part(id: &str) -> String {
    format!("media/{id}")
}

/// Adds every clip the deck uses to a package. The file name is the id: the
/// source name is not needed to play it.
pub(crate) fn write_media(
    document: &PresentationDocument,
    archive: &mut PackageArchive,
    entries: &mut Vec<ManifestEntry>,
) -> Result<(), String> {
    for id in document.used_media() {
        let asset = document
            .media
            .get(id)
            .ok_or_else(|| format!("media '{id}' has no data and cannot be saved"))?;
        archive
            .add(&part(id), asset.bytes.as_ref().clone())
            .map_err(|error| error.to_string())?;
        entries.push(ManifestEntry {
            path: part(id),
            mime: MimeType::parse(asset.mime())
                .map_err(|error| format!("invalid media type: {error}"))?,
            size: asset.bytes.len() as u64,
            sha256: Checksum::from_bytes(zip::sha256(&asset.bytes)),
        });
    }
    Ok(())
}

/// Reads the clips the document uses; a missing one means the deck is damaged.
/// `fetch` supplies clips stored outside the package (recovery drafts). Every
/// load path ends here, so file-supplied timings are bounded here too.
pub(crate) fn read_media(
    document: &mut PresentationDocument,
    archive: &PackageArchive,
    fetch: &dyn Fn(&str) -> Option<Vec<u8>>,
) -> Result<(), String> {
    for narration in document.narrations.values_mut() {
        narration.ms = narration.ms.min(MAX_NARRATION_MS);
    }
    for entry in document.slides.iter_mut().flat_map(|s| &mut s.animations) {
        entry.duration_ms = entry.duration_ms.min(MAX_BUILD_MS);
        entry.delay_ms = entry.delay_ms.min(MAX_BUILD_MS);
    }
    let wanted: Vec<String> = document
        .used_media()
        .into_iter()
        .map(String::from)
        .collect();
    for id in wanted {
        let bytes = archive
            .get(&part(&id))
            .map(<[u8]>::to_vec)
            .or_else(|| fetch(&id))
            .ok_or_else(|| format!("media data '{id}' is missing from the deck"))?;
        let asset = MediaAsset::from_bytes(&id, bytes)
            .map_err(|error| format!("media '{id}' is damaged: {error}"))?;
        if asset.id != id {
            return Err(format!("media '{id}' does not match its stored data"));
        }
        document.media.insert(id, asset);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{load_presentation_session, save_presentation_session, ImageAsset};

    #[test]
    fn a_clip_and_a_soundtrack_survive_save_and_open() {
        let mut png = Vec::new();
        image::DynamicImage::new_rgb8(4, 2)
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        let clip = MediaAsset::from_bytes("Talk.MP4", vec![1, 2, 3]).unwrap();
        let tune = MediaAsset::from_bytes("tune.mp3", vec![4, 5]).unwrap();
        assert!(clip.is_video() && !tune.is_video());
        assert!(MediaAsset::from_bytes("notes.txt", vec![1]).is_err());
        let mut session = PresentationSession::new(PresentationDocument::new("d", "D"));
        let poster = ImageAsset::from_bytes("Talk.MP4", png).unwrap();
        session.insert_media(clip.clone(), poster).unwrap();
        session.set_soundtrack(Some(tune.clone()));
        let opened =
            load_presentation_session(&save_presentation_session(&session).unwrap()).unwrap();
        let slide = opened.document.active_slide().unwrap();
        let element = slide.elements.last().unwrap();
        assert_eq!(
            opened.document.media_for(element).unwrap().bytes,
            clip.bytes
        );
        assert_eq!(opened.document.soundtrack.as_ref(), Some(&tune.id));
        assert_eq!(*opened.document.media[&tune.id].bytes, vec![4, 5]);

        let voice = MediaAsset::from_bytes("voice.m4a", vec![6]).unwrap();
        session.record_narration("s1", voice.clone(), 1500);
        let opened =
            load_presentation_session(&save_presentation_session(&session).unwrap()).unwrap();
        assert_eq!(opened.document.narrations["s1"].ms, 1500);
        assert_eq!(*opened.document.media[&voice.id].bytes, vec![6]);

        // Absurd stored times are bounded on load.
        session.record_narration("s1", voice, u32::MAX);
        let opened =
            load_presentation_session(&save_presentation_session(&session).unwrap()).unwrap();
        assert_eq!(opened.document.narrations["s1"].ms, MAX_NARRATION_MS);
    }

    #[test]
    fn a_clip_survives_a_pptx_round_trip() {
        let mut png = Vec::new();
        image::DynamicImage::new_rgb8(4, 2)
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        let clip = MediaAsset::from_bytes("talk.mp4", vec![1, 2, 3]).unwrap();
        let mut session = PresentationSession::new(PresentationDocument::new("d", "D"));
        let poster = ImageAsset::from_bytes("talk.mp4", png).unwrap();
        session.insert_media(clip.clone(), poster).unwrap();
        let pptx = crate::export_pptx(&session).unwrap();
        assert!(crate::inspect_pptx_unsupported(&pptx)
            .unwrap()
            .iter()
            .all(|warning| !warning.contains("clips")));
        let imported = crate::import_pptx(&pptx).unwrap();
        let element = imported.slides[0].elements.last().unwrap();
        assert_eq!(imported.media_for(element).unwrap().bytes, clip.bytes);
        assert!(imported.asset_for(element).is_some(), "the poster came too");
    }
}
