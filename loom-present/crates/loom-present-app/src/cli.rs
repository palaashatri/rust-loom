//! Command-line argument parsing, validation, help, and version output for Loom Present.

pub(crate) const DEFAULT_SIZE: (u32, u32) = (1280, 800);

pub(crate) struct Args {
    pub screenshot: Option<String>,
    pub export_movie: Option<String>,
    pub smoke: bool,
    pub palette: bool,
    pub journey: Option<String>,
    pub size: (u32, u32),
    pub theme: String,
    /// True when `--theme` was given: it overrides the saved appearance.
    pub theme_explicit: bool,
    pub rtl: bool,
    pub text_scale: f32,
    pub scale_factor: f32,
    pub open: Option<String>,
    pub theme_chooser: bool,
    pub perf_hud: bool,
    pub show_help: bool,
    pub show_version: bool,
}

pub(crate) fn help_text() -> &'static str {
    "\
Loom Present - Local-first presentation editor

USAGE:
    loom-present [OPTIONS] [FILE]

OPTIONS:
    --open <PATH>             Open a .loomdeck or .pptx presentation file
    --screenshot <PATH>       Render a headless PNG screenshot and exit
    --journey <DIR>           Run scripted manipulation journey and save PNGs
    --export-movie <PATH>     Export the --open deck as MP4 or GIF (needs FFmpeg) and exit
    --smoke                   Verify window creation and exit
    --palette                 Start with the command palette open
    --theme-chooser           Start with the template/theme chooser open
    --size <WxH>              Window dimensions (default: 1280x800)
    --theme <NAME>            Theme ID (light, dark, high-contrast, monokai-dark, nord, ...)
    --rtl                     Enable right-to-left layout
    --text-scale <FACTOR>     UI text scale factor in 1.0..=2.0
    --scale-factor <FACTOR>   Display pixel density scale in 1.0..=4.0
    --perf-hud                Show live FPS/RSS performance HUD in status bar
    -h, --help                Print help information
    -V, --version             Print version information"
}

pub(crate) fn version_text() -> String {
    format!("loom-present {}", env!("CARGO_PKG_VERSION"))
}

pub(crate) fn parse_args() -> Result<Args, String> {
    parse_args_from(std::env::args().skip(1))
}

pub(crate) fn parse_args_from<I>(iter: I) -> Result<Args, String>
where
    I: IntoIterator<Item = String>,
{
    let mut args = Args {
        screenshot: None,
        export_movie: None,
        smoke: false,
        palette: false,
        journey: None,
        size: DEFAULT_SIZE,
        theme: "light".into(),
        theme_explicit: false,
        rtl: false,
        text_scale: 1.0,
        scale_factor: 1.0,
        open: None,
        theme_chooser: false,
        perf_hud: false,
        show_help: false,
        show_version: false,
    };
    let mut iterator = iter.into_iter();
    while let Some(argument) = iterator.next() {
        match argument.as_str() {
            "-h" | "--help" => {
                args.show_help = true;
                return Ok(args);
            }
            "-V" | "--version" => {
                args.show_version = true;
                return Ok(args);
            }
            "--screenshot" => {
                args.screenshot = Some(iterator.next().ok_or("--screenshot needs a path")?)
            }
            "--export-movie" => {
                args.export_movie = Some(iterator.next().ok_or("--export-movie needs a path")?)
            }
            "--smoke" => args.smoke = true,
            "--palette" => args.palette = true,
            "--journey" => {
                args.journey = Some(
                    iterator
                        .next()
                        .ok_or("--journey needs an output directory")?,
                );
            }
            "--size" => {
                let value = iterator.next().ok_or("--size needs WxH")?;
                let (width, height) = value.split_once('x').ok_or("--size must be WxH")?;
                args.size = (
                    width.parse().map_err(|_| "bad width")?,
                    height.parse().map_err(|_| "bad height")?,
                );
            }
            "--theme" => {
                let theme = iterator.next().ok_or("--theme needs a name")?;
                if loom_desktop::appearance::Appearance::from_id(&theme).is_none() {
                    return Err(format!("unknown theme: {theme}"));
                }
                args.theme = theme;
                args.theme_explicit = true;
            }
            "--rtl" => args.rtl = true,
            "--text-scale" => {
                let scale: f32 = iterator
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
                let factor: f32 = iterator
                    .next()
                    .ok_or("--scale-factor needs a factor")?
                    .parse()
                    .map_err(|_| "bad --scale-factor factor")?;
                if !(1.0..=4.0).contains(&factor) {
                    return Err("--scale-factor must be between 1.0 and 4.0".to_string());
                }
                args.scale_factor = factor;
            }
            "--theme-chooser" => args.theme_chooser = true,
            "--perf-hud" => args.perf_hud = true,
            "--open" => args.open = Some(iterator.next().ok_or("--open needs a path")?),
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
    fn help_version_perf_hud_and_theme_validation_work() {
        let h = parse_args_from(["--help".to_string()]).expect("help");
        assert!(h.show_help);
        let h2 = parse_args_from(["-h".to_string()]).expect("short help");
        assert!(h2.show_help);
        let v = parse_args_from(["--version".to_string()]).expect("version");
        assert!(v.show_version);
        let v2 = parse_args_from(["-V".to_string()]).expect("short version");
        assert!(v2.show_version);
        let p = parse_args_from(["--perf-hud".to_string()]).expect("perf hud");
        assert!(p.perf_hud);
        let ok = parse_args_from(["--theme".to_string(), "nord".to_string()]).expect("nord theme");
        assert_eq!(ok.theme, "nord");
        assert!(ok.theme_explicit);
        let bad = parse_args_from(["--theme".to_string(), "not-a-theme".to_string()]);
        assert!(bad.is_err());
    }
}
