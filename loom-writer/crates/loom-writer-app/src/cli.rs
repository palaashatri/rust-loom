//! Command-line argument parsing, help/version output, and validation for Loom Writer.

use crate::launch_position;
use crate::templates::{parse_template_id, TemplateId};

pub(crate) const DEFAULT_SIZE: (u32, u32) = (1280, 800);

#[derive(Debug)]
pub(crate) struct Args {
    pub screenshot: Option<String>,
    pub smoke: bool,
    pub palette: bool,
    pub journey: Option<String>,
    pub size: (u32, u32),
    pub position: Option<(i32, i32)>,
    pub theme: String,
    /// True when `--theme` was given: it overrides the saved appearance.
    pub theme_explicit: bool,
    pub rtl: bool,
    pub text_scale: f32,
    /// Real device scale factor (pixel density), independent of `text_scale`.
    pub scale_factor: f32,
    pub open: Option<String>,
    pub template: Option<TemplateId>,
    pub template_chooser: bool,
    pub inspector: bool,
    /// Capture with the Document tab showing in the inspector.
    pub document_tab: bool,
    /// Capture with the outline navigator showing.
    pub navigator: bool,
    pub comment: Option<String>,
    pub table: bool,
    /// Capture the Quick Start sample instead of a blank document.
    pub sample: bool,
    pub welcome_guide: bool,
    pub start_hub: bool,
    pub print_preview: bool,
    pub word_count: bool,
    pub perf_hud: bool,
    pub help: bool,
    pub version: bool,
}

impl Default for Args {
    fn default() -> Self {
        Self {
            screenshot: None,
            smoke: false,
            palette: false,
            journey: None,
            size: DEFAULT_SIZE,
            position: None,
            theme: "light".to_string(),
            theme_explicit: false,
            rtl: false,
            text_scale: 1.0,
            scale_factor: 1.0,
            open: None,
            template: None,
            template_chooser: false,
            inspector: false,
            document_tab: false,
            navigator: false,
            comment: None,
            table: false,
            sample: false,
            welcome_guide: false,
            start_hub: false,
            print_preview: false,
            word_count: false,
            perf_hud: false,
            help: false,
            version: false,
        }
    }
}

pub(crate) fn help_text() -> &'static str {
    concat!(
        "Loom Writer — Local-first Word Processor\n\n",
        "USAGE:\n",
        "  loom-writer [OPTIONS] [FILE]\n\n",
        "OPTIONS:\n",
        "  -h, --help                 Show this help message and exit\n",
        "  -V, --version              Show version information and exit\n",
        "      --open <PATH>          Open a .loomdoc or .docx file\n",
        "      --template <ID>        Start from a template (blank, report, letter, cv, newsletter)\n",
        "      --theme <NAME>         Theme (system, light, dark, high-contrast, ...)\n",
        "      --rtl                  Use right-to-left interface layout\n",
        "      --text-scale <FACTOR>  UI text scale factor (1.0..=2.0)\n",
        "      --scale-factor <N>     Device pixel scale factor (1.0..=4.0)\n",
        "      --size <WxH>           Window dimensions in pixels (default 1280x800)\n",
        "      --position <X,Y>       Window position\n",
        "      --perf-hud             Enable performance HUD overlay\n",
        "      --start-hub            Open the Start Hub on launch\n",
        "      --welcome-guide        Open the Welcome Guide on launch\n",
        "      --template-chooser     Open the Template Chooser on launch\n",
        "      --screenshot <PATH>    Render a headless screenshot and exit\n",
        "      --journey <DIR>        Run headless workflow journey captures and exit\n",
        "      --smoke                Render a headless smoke screenshot and exit\n",
    )
}

pub(crate) fn version_text() -> String {
    format!("loom-writer {}", env!("CARGO_PKG_VERSION"))
}

pub(crate) fn parse_args() -> Result<Args, String> {
    parse_args_from(std::env::args().skip(1))
}

pub(crate) fn parse_args_from<I, S>(raw_args: I) -> Result<Args, String>
where
    I: IntoIterator<Item = S>,
    S: Into<String>,
{
    let mut args = Args::default();
    let mut it = raw_args.into_iter().map(Into::into);
    while let Some(a) = it.next() {
        match a.as_str() {
            "-h" | "--help" => args.help = true,
            "-V" | "--version" => args.version = true,
            "--screenshot" => {
                args.screenshot = Some(it.next().ok_or("--screenshot needs a path")?);
            }
            "--smoke" => args.smoke = true,
            "--palette" => args.palette = true,
            "--journey" => {
                args.journey = Some(it.next().ok_or("--journey needs an output directory")?);
            }
            "--size" => {
                let v = it.next().ok_or("--size needs WxH")?;
                let (w, h) = v.split_once('x').ok_or("--size must be WxH")?;
                args.size = (
                    w.parse().map_err(|_| "bad --size width")?,
                    h.parse().map_err(|_| "bad --size height")?,
                );
            }
            "--position" => {
                let value = it.next().ok_or("--position needs X,Y")?;
                args.position = Some(launch_position::parse(&value)?);
            }
            "--theme" => {
                let t = it.next().ok_or("--theme needs a name")?;
                if loom_desktop::Appearance::from_id(&t).is_none() {
                    return Err(format!("unknown theme: {t}"));
                }
                args.theme = t;
                args.theme_explicit = true;
            }
            "--rtl" => args.rtl = true,
            "--text-scale" => {
                let scale: f32 = it
                    .next()
                    .ok_or("--text-scale needs a factor")?
                    .parse()
                    .map_err(|_| "bad --text-scale factor")?;
                if !(1.0..=2.0).contains(&scale) {
                    return Err("--text-scale must be between 1.0 and 2.0".to_string());
                }
                args.text_scale = scale;
            }
            "--scale-factor" => {
                let factor: f32 = it
                    .next()
                    .ok_or("--scale-factor needs a factor")?
                    .parse()
                    .map_err(|_| "bad --scale-factor factor")?;
                if !(1.0..=4.0).contains(&factor) {
                    return Err("--scale-factor must be between 1.0 and 4.0".to_string());
                }
                args.scale_factor = factor;
            }
            "--open" => {
                args.open = Some(it.next().ok_or("--open needs a path")?);
            }
            "--template" => {
                let value = it.next().ok_or("--template needs an id")?;
                args.template = Some(parse_template_id(&value).ok_or_else(|| {
                    format!("unknown template: {value} (expected blank, report, letter, cv, or newsletter)")
                })?);
            }
            "--template-chooser" => args.template_chooser = true,
            "--inspector" => args.inspector = true,
            "--document-tab" => args.document_tab = true,
            "--navigator" => args.navigator = true,
            "--comment" => {
                let body = it.next().ok_or("--comment needs a body")?;
                args.comment = Some(body);
            }
            "--table" => args.table = true,
            "--sample" => args.sample = true,
            "--welcome-guide" => args.welcome_guide = true,
            "--start-hub" => args.start_hub = true,
            "--print-preview" => args.print_preview = true,
            "--word-count" => args.word_count = true,
            "--perf-hud" => args.perf_hud = true,
            other if !other.starts_with('-') && args.open.is_none() => {
                args.open = Some(other.to_string());
            }
            other => return Err(format!("unknown argument: {other}")),
        }
    }
    Ok(args)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_help_version_and_perf_hud_flags() {
        assert!(parse_args_from(["--help"]).expect("help").help);
        assert!(parse_args_from(["-h"]).expect("short help").help);
        assert!(parse_args_from(["--version"]).expect("version").version);
        assert!(parse_args_from(["-V"]).expect("short version").version);
        assert!(parse_args_from(["--perf-hud"]).expect("perf hud").perf_hud);
        assert!(help_text().contains("USAGE:"));
        assert!(version_text().starts_with("loom-writer "));
    }
}
