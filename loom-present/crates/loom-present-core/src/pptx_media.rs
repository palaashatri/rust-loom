//! Audio and video clips in PPTX: a `p:pic` poster whose `p:nvPr` links the clip.

use crate::pptx_import::parse_rels_typed;
use crate::MediaAsset;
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

/// The embedded clip a `p:pic` plays, if it has one Loom can store.
pub(crate) fn clip_in(
    pic_xml: &str,
    rids: &BTreeMap<String, String>,
    archive: &PackageArchive,
) -> Option<MediaAsset> {
    if !is_clip(pic_xml) {
        return None;
    }
    let rid = attr(pic_xml, "p14:media", "r:embed")
        .or_else(|| attr(pic_xml, "videoFile", "r:link"))
        .or_else(|| attr(pic_xml, "audioFile", "r:link"))?;
    let path = rids.get(rid)?;
    let name = path.rsplit('/').next()?;
    MediaAsset::from_bytes(name, archive.get(path)?.to_vec()).ok()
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
        let slide = text(path).unwrap_or_default();
        for pic in slide.split("</p:pic>") {
            let Some(start) = pic.rfind("<p:pic>") else {
                continue;
            };
            let pic = &pic[start..];
            if !is_clip(pic) {
                continue;
            }
            match clip_in(pic, &rels, archive) {
                Some(_) => imported.extend(
                    rels.values()
                        .filter(|target| target.starts_with("ppt/media/"))
                        .cloned(),
                ),
                None => lost = true,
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
