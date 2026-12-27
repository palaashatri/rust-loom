//! SVG rendering of a projected Motion frame, shared by the stage preview and export.

use super::*;

fn xml_escape(value: &str) -> String {
    value
        .chars()
        .filter(|character| {
            matches!(*character, '\t' | '\n' | '\r')
                || ('\u{20}'..='\u{D7FF}').contains(character)
                || ('\u{E000}'..='\u{FFFD}').contains(character)
                || ('\u{10000}'..='\u{10FFFF}').contains(character)
        })
        .collect::<String>()
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

pub(crate) fn render_projected_frame_svg(frame: &MotionFrameProjection) -> String {
    let mut svg = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{}\" height=\"{}\" viewBox=\"0 0 {} {}\">\n  <rect width=\"{}\" height=\"{}\" fill=\"{}\"/>\n",
        frame.width, frame.height, frame.width, frame.height, frame.width, frame.height, FRAME_BACKGROUND
    );
    for layer in &frame.layers {
        if !layer.visible {
            continue;
        }
        let name = xml_escape(&layer.name);
        let transform = format!(
            "translate({:.3} {:.3}) rotate({:.3}) scale({:.5})",
            layer.x, layer.y, layer.rotation, layer.scale
        );
        match layer.layer_type.as_str() {
            "Text" => svg.push_str(&format!(
                "  <text transform=\"{transform}\" opacity=\"{:.5}\" text-anchor=\"middle\" fill=\"{FRAME_FOREGROUND}\" font-family=\"sans-serif\" font-size=\"72\">{name}</text>\n",
                layer.opacity
            )),
            "VectorShape" => svg.push_str(&format!(
                "  <rect transform=\"{transform}\" opacity=\"{:.5}\" x=\"-180\" y=\"-100\" width=\"360\" height=\"200\" rx=\"24\" fill=\"{FRAME_ACCENT}\"/>\n",
                layer.opacity
            )),
            "ParticleEmitter" => {}
            _ => svg.push_str(&format!(
                "  <g transform=\"{transform}\" opacity=\"{:.5}\"><rect x=\"-160\" y=\"-90\" width=\"320\" height=\"180\" rx=\"16\" fill=\"{FRAME_SURFACE}\" stroke=\"{FRAME_ACCENT}\"/><text y=\"8\" text-anchor=\"middle\" fill=\"{FRAME_FOREGROUND}\" font-family=\"sans-serif\" font-size=\"28\">{name}</text></g>\n",
                layer.opacity
            )),
        }
        if !layer.particles.is_empty() {
            svg.push_str(&format!(
                "  <g transform=\"{transform}\" opacity=\"{:.5}\">",
                layer.opacity
            ));
            for particle in &layer.particles {
                svg.push_str(&format!(
                    "<circle cx=\"{:.3}\" cy=\"{:.3}\" r=\"{:.3}\" fill=\"{}\" opacity=\"{:.5}\"/>",
                    particle.x,
                    particle.y,
                    particle.radius_px,
                    layer.particle_fill,
                    particle.opacity
                ));
            }
            svg.push_str("</g>\n");
        }
    }
    svg.push_str("</svg>\n");
    svg
}
