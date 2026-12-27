//! Audio and video clips in PPTX: a `p:pic` poster whose `p:nvPr` links the clip.

use crate::pptx_import::{extract_attr, parse_rels_typed};
use crate::pptx_layout::normalize_pptx_prefixes;
use crate::{ImageAsset, MediaAsset};
use loom_package::zip::PackageArchive;
use std::collections::BTreeMap;

const P14: &str = "http://schemas.microsoft.com/office/powerpoint/2010/main";
/// Relationship type of the embedded copy PowerPoint 2010 and later plays.
pub(crate) const MEDIA_REL: &str = "http://schemas.microsoft.com/office/2007/relationships/media";

/// The `p:nvPr` of a picture that plays a clip: `link` is the video or audio
/// relationship, `embed` the media one.
pub(crate) fn nv_pr(video: bool, link: &str, embed: &str) -> String {
    let file = if video { "videoFile" } else { "audioFile" };
    format!(
        "<p:nvPr><a:{file} r:link=\"{link}\"/><p:extLst><p:ext uri=\"{{DAA4B4D4-6D71-4841-9C94-3DE7FCFB9230}}\"><p14:media xmlns:p14=\"{P14}\" r:embed=\"{embed}\"/></p:ext></p:extLst></p:nvPr>"
    )
}

fn attr<'a>(xml: &'a str, after: &str, name: &str) -> Option<&'a str> {
    let tag = &xml[xml.find(after)?..];
    let tag = &tag[..tag.find('>')?];
    let value = &tag[tag.find(name)? + name.len()..];
    value.strip_prefix("=\"")?.split('"').next()
}

fn is_clip(pic_xml: &str) -> bool {
    pic_xml.contains("videoFile") || pic_xml.contains("audioFile")
}

/// The package part a `p:pic` plays, when its clip relationship resolves.
fn clip_target<'a>(pic_xml: &str, rids: &'a BTreeMap<String, String>) -> Option<&'a String> {
    if !is_clip(pic_xml) {
        return None;
    }
    let rid = attr(pic_xml, "p14:media", "r:embed")
        .or_else(|| attr(pic_xml, "videoFile", "r:link"))
        .or_else(|| attr(pic_xml, "audioFile", "r:link"))?;
    rids.get(rid)
}

/// The embedded clip a `p:pic` plays, if it has one Loom can store.
pub(crate) fn clip_in(
    pic_xml: &str,
    rids: &BTreeMap<String, String>,
    archive: &PackageArchive,
) -> Option<MediaAsset> {
    let path = clip_target(pic_xml, rids)?;
    let name = path.rsplit('/').next()?;
    MediaAsset::from_bytes(name, archive.get(path)?.to_vec()).ok()
}

/// Whether the picture's poster loads as an image. The importer adds a clip only
/// alongside its poster, so a clip with a broken poster is not imported.
fn poster_loads(pic_xml: &str, rids: &BTreeMap<String, String>, archive: &PackageArchive) -> bool {
    let blip = &pic_xml[pic_xml.find("<a:blip").unwrap_or(0)..];
    let Some(path) = extract_attr(blip, "r:embed").and_then(|rid| rids.get(&rid)) else {
        return false;
    };
    let name = path.rsplit('/').next().unwrap_or("picture");
    archive
        .get(path)
        .is_some_and(|bytes| ImageAsset::from_bytes(name, bytes.to_vec()).is_ok())
}

/// Whether the package holds audio or video that no slide picture brings in.
pub(crate) fn has_unimported_media(archive: &PackageArchive) -> bool {
    let mut imported = std::collections::BTreeSet::new();
    let mut lost = false;
    for path in archive.paths() {
        let Some(file) = path.strip_prefix("ppt/slides/") else {
            continue;
        };
        if file.contains('/') || !file.ends_with(".xml") {
            continue;
        }
        let text = |part: &str| {
            archive
                .get(part)
                .map(|bytes| String::from_utf8_lossy(bytes).into_owned())
        };
        let rels: BTreeMap<String, String> = text(&format!("ppt/slides/_rels/{file}.rels"))
            .map(|xml| parse_rels_typed(&xml, "ppt/slides"))
            .unwrap_or_default()
            .into_iter()
            .map(|(id, (target, _))| (id, target))
            .collect();
        // Canonical prefixes and quotes, so the clip and poster are found as the importer finds them.
        let slide = normalize_pptx_prefixes(&text(path).unwrap_or_default()).into_owned();
        for pic in slide.split("</p:pic>") {
            let Some(start) = pic.rfind("<p:pic>") else {
                continue;
            };
            let pic = &pic[start..];
            if !is_clip(pic) {
                continue;
            }
            match clip_target(pic, &rels) {
                Some(target)
                    if clip_in(pic, &rels, archive).is_some()
                        && poster_loads(pic, &rels, archive) =>
                {
                    imported.insert(target.clone());
                }
                _ => lost = true,
            }
        }
    }
    lost || archive.paths().iter().any(|path| {
        let ext = path.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
        path.starts_with("ppt/media/")
            && (crate::media_extensions(true).contains(&ext.as_str())
                || crate::media_extensions(false).contains(&ext.as_str()))
            && !imported.contains(*path)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const NS: &str = "xmlns:p=\"http://schemas.openxmlformats.org/presentationml/2006/main\" \
        xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\" \
        xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\"";

    fn png() -> Vec<u8> {
        let mut out = std::io::Cursor::new(Vec::new());
        image::DynamicImage::new_rgba8(2, 2)
            .write_to(&mut out, image::ImageFormat::Png)
            .unwrap();
        out.into_inner()
    }

    /// A slide with one clip picture, its poster, and the clip's media part.
    /// `quoted` writes the same markup with single quotes.
    fn deck(poster: Vec<u8>, extra_media: bool, quoted: bool) -> PackageArchive {
        let slide = format!(
            "<p:sld {NS}><p:cSld><p:spTree><p:pic><p:nvPicPr><p:cNvPr id=\"2\" name=\"Clip\"/>\
            <p:cNvPicPr/>{}</p:nvPicPr><p:blipFill><a:blip r:embed=\"rId2\"/></p:blipFill>\
            <p:spPr/></p:pic></p:spTree></p:cSld></p:sld>",
            nv_pr(true, "rId3", "rId4")
        );
        let slide = if quoted {
            slide.replace('"', "'")
        } else {
            slide
        };
        let mut rels = String::from("<Relationships>");
        rels += "<Relationship Id=\"rId2\" Type=\"image\" Target=\"../media/poster.png\"/>";
        rels += "<Relationship Id=\"rId3\" Type=\"video\" Target=\"../media/clip.mp4\"/>";
        rels += "<Relationship Id=\"rId4\" Type=\"media\" Target=\"../media/clip.mp4\"/>";
        if extra_media {
            rels += "<Relationship Id=\"rId9\" Type=\"audio\" Target=\"../media/unused.mp3\"/>";
        }
        rels += "</Relationships>";
        let mut archive = PackageArchive::new();
        archive
            .add("ppt/slides/slide1.xml", slide.into_bytes())
            .unwrap();
        archive
            .add("ppt/slides/_rels/slide1.xml.rels", rels.into_bytes())
            .unwrap();
        archive.add("ppt/media/poster.png", poster).unwrap();
        archive
            .add("ppt/media/clip.mp4", b"video-bytes".to_vec())
            .unwrap();
        if extra_media {
            archive
                .add("ppt/media/unused.mp3", b"audio-bytes".to_vec())
                .unwrap();
        }
        archive
    }

    #[test]
    fn a_clip_with_a_loadable_poster_is_imported_without_a_warning() {
        assert!(!has_unimported_media(&deck(png(), false, false)));
    }

    #[test]
    fn a_clip_whose_poster_does_not_load_is_reported_as_lost() {
        // The importer adds a clip only alongside its poster, so this clip is lost.
        assert!(has_unimported_media(&deck(
            b"not an image".to_vec(),
            false,
            false
        )));
    }

    #[test]
    fn unused_media_is_reported_even_beside_a_clip_that_imports() {
        assert!(has_unimported_media(&deck(png(), true, false)));
    }

    #[test]
    fn single_quoted_markup_is_read_as_the_importer_reads_it() {
        assert!(!has_unimported_media(&deck(png(), false, true)));
    }
}
