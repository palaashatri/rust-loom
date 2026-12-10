//! Command-palette catalog for Loom Motion.
//!
//! Extracted from the crate root so the palette can grow without
//! breaching the root module's byte ceiling. Each entry maps to one
//! application callback, so palette invocation and toolbar clicks share
//! a single dispatch path in `wire_palette`.

use crate::MotionApp;

/// Commands exposed through the command palette.
#[derive(Debug, Clone)]
pub(crate) enum PaletteAction {
    NewComp,
    OpenComp,
    SaveComp,
    SaveAsComp,
    Undo,
    Redo,
    ExportFrame,
    ExportPngSequence,
    ExportVideo,
    GenerateAudioKeyframes,
    AddLayer,
    AddParticleEmitter,
    PlayPause,
    StepBack,
    StepForward,
    ToggleLoop,
    Zoom,
}

pub(crate) struct PaletteCommand {
    pub(crate) action: PaletteAction,
    pub(crate) id: &'static str,
    pub(crate) label: &'static str,
    pub(crate) shortcut: &'static str,
}

pub(crate) fn master_palette(app: &MotionApp) -> Vec<PaletteCommand> {
    vec![
        PaletteCommand {
            action: PaletteAction::NewComp,
            id: "motion.new",
            label: "New Composition",
            shortcut: "Ctrl+N",
        },
        PaletteCommand {
            action: PaletteAction::OpenComp,
            id: "motion.open",
            label: "Open Composition",
            shortcut: "Ctrl+O",
        },
        PaletteCommand {
            action: PaletteAction::SaveComp,
            id: "motion.save",
            label: "Save Composition",
            shortcut: "Ctrl+S",
        },
        PaletteCommand {
            action: PaletteAction::SaveAsComp,
            id: "motion.save-as",
            label: "Save Composition As",
            shortcut: "Ctrl+Shift+S",
        },
        PaletteCommand {
            action: PaletteAction::Undo,
            id: "motion.undo",
            label: "Undo",
            shortcut: "Ctrl+Z",
        },
        PaletteCommand {
            action: PaletteAction::Redo,
            id: "motion.redo",
            label: "Redo",
            shortcut: "Ctrl+Shift+Z",
        },
        PaletteCommand {
            action: PaletteAction::ExportFrame,
            id: "motion.export-frame",
            label: "Export SVG Frame",
            shortcut: "Ctrl+E",
        },
        PaletteCommand {
            action: PaletteAction::ExportPngSequence,
            id: "motion.export-png-sequence",
            label: "Export PNG Sequence",
            shortcut: "",
        },
        PaletteCommand {
            action: PaletteAction::ExportVideo,
            id: "motion.export-video",
            label: "Export Video (MP4)",
            shortcut: "",
        },
        PaletteCommand {
            action: PaletteAction::GenerateAudioKeyframes,
            id: "motion.audio-keyframes",
            label: "Generate Audio-Driven Keyframes",
            shortcut: "",
        },
        PaletteCommand {
            action: PaletteAction::AddLayer,
            id: "motion.layer.add",
            label: "Add Motion Layer",
            shortcut: "",
        },
        PaletteCommand {
            action: PaletteAction::AddParticleEmitter,
            id: "motion.layer.add-particle-emitter",
            label: "Add Particle Emitter",
            shortcut: "",
        },
        PaletteCommand {
            action: PaletteAction::PlayPause,
            id: "motion.play",
            label: "Play / Pause Preview",
            shortcut: "Space",
        },
        PaletteCommand {
            action: PaletteAction::StepBack,
            id: "motion.step-back",
            label: "Step Back One Frame",
            shortcut: "Left",
        },
        PaletteCommand {
            action: PaletteAction::StepForward,
            id: "motion.step-forward",
            label: "Step Forward One Frame",
            shortcut: "Right",
        },
        PaletteCommand {
            action: PaletteAction::ToggleLoop,
            id: "motion.loop",
            label: "Toggle Loop",
            shortcut: "L",
        },
        PaletteCommand {
            action: PaletteAction::Zoom,
            id: "motion.zoom",
            label: "Zoom",
            shortcut: "",
        },
    ]
    .into_iter()
    .filter(|c| match c.action {
        PaletteAction::Undo => app.get_can_undo(),
        PaletteAction::Redo => app.get_can_redo(),
        _ => true,
    })
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_includes_add_particle_emitter_entry() {
        loom_test_support::capture::set_platform();
        let app = MotionApp::new().expect("create app");
        let commands = master_palette(&app);
        let entry = commands
            .iter()
            .find(|command| command.id == "motion.layer.add-particle-emitter")
            .expect("particle emitter palette entry");
        assert_eq!(entry.label, "Add Particle Emitter");
        assert!(matches!(entry.action, PaletteAction::AddParticleEmitter));
        // The entry sits next to Add Motion Layer for discoverability.
        let add_layer = commands
            .iter()
            .position(|command| command.id == "motion.layer.add")
            .expect("add layer entry");
        let emitter = commands
            .iter()
            .position(|command| command.id == "motion.layer.add-particle-emitter")
            .expect("emitter entry position");
        assert_eq!(emitter, add_layer + 1);
    }
}
