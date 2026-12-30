//! CLI options

pub use clap::Parser;

use std::{path::PathBuf, time::Duration};

use anyhow::{Result, bail};
use clap::{ValueEnum, builder::TypedValueParser as _};

use crate::http::Url;

/// Synology Photos or Immich album fullscreen slideshow
///
/// Project website: <https://github.com/caleb9/syno-photo-frame>
#[derive(Debug, Parser)]
#[command(author, version, about)]
pub struct Cli {
    /// Backend service hosting a shared photo album
    #[arg(long = "backend", value_enum, default_value_t = Backend::Auto)]
    pub backend: Backend,

    /// Link to a publicly shared album on Synology Photos or Immich
    ///
    /// Note that the album's privacy settings must be set to Public
    pub share_link: Url,

    /// Link protection password if set in the album sharing settings
    #[arg(short = 'p', long = "password")]
    pub password: Option<String>,

    /// Photo change interval in seconds
    ///
    /// Must be greater or equal to 5. Note that it is only guaranteed that the display time will
    /// not be shorter than specified value, but it may exceed this value if next photo fetching and
    /// processing takes longer time
    #[arg(
        short = 'i',
        long = "interval",
        default_value = "30",
        value_parser = try_parse_duration)]
    pub photo_change_interval: Duration,

    /// Slideshow ordering
    #[arg(short = 'o', long, value_enum, default_value_t = Order::ByDate)]
    pub order: Order,

    /// Start at randomly selected photo, then continue according to --order
    #[arg(long, default_value_t = false)]
    pub random_start: bool,

    /// Transition effect
    #[arg(short = 't', long, value_enum, default_value_t = Transition::Crossfade)]
    pub transition: Transition,

    /// Background fill effect
    #[arg(long, value_enum, default_value_t = Background::Blur)]
    pub background: Background,

    /// Rotate display to match screen orientation
    #[arg(
        long = "rotate",
        default_value = "0",
        value_parser =
            clap::builder::PossibleValuesParser::new(ROTATIONS).map(Rotation::from)
    )]
    pub rotation: Rotation,

    /// Path to a JPEG file to display during startup, replacing the default splash-screen
    #[arg(long)]
    pub splash: Option<PathBuf>,

    /// Enable display of photo shooting datetime and location (if available)
    ///
    /// Date format is determined by the --datetime-format option, and system's locale.
    #[arg(long, default_value_t = false)]
    pub display_photo_info: bool,

    /// Format for datetime display. Requires --display-photo-info.
    ///
    /// See https://docs.rs/chrono/latest/chrono/format/strftime/ for possible formatting syntax.
    /// Default is "%x" (date only, according to system's locale). Adjust LC_ALL, LC_TIME or LANG
    /// environment variables to control the format (see https://wiki.debian.org/Locale).
    /// Fallback locale: POSIX
    #[arg(long)]
    pub datetime_format: Option<String>,

    /// Color of datetime and location text
    ///
    /// Useful only with `--display-photo-info`. Accepts hexadecimal RGB color code (e.g. "FFAA00").
    /// Orange by default.
    #[arg(long, default_value = "FFAA00")]
    pub text_color: String,

    /// HTTP request timeout in seconds
    ///
    /// Must be greater or equal to 5. When server does not respond within the timeout, an
    /// error is displayed. Try to increase the value for slow connections
    #[arg(
        long = "timeout",
        default_value_t = 30,
        value_parser = clap::value_parser!(u16).range(5..))]
    pub timeout_seconds: u16,

    /// Requested size of the photo as fetched from the Synology Photos. Can reduce network and CPU
    /// utilization at the cost of image quality. Note: photos are still scaled to full-screen
    /// size. Ignored when using Immich backend.
    #[arg(long, value_enum, default_value_t = SourceSize::L)]
    pub source_size: SourceSize,

    /// Play silent Synology MP4/MOV previews during the slide interval (requires FFmpeg 7+).
    #[arg(long)]
    pub play_videos: bool,

    /// Disable checking for updates during startup
    #[arg(long, default_value_t = false)]
    pub disable_update_check: bool,
}

fn try_parse_duration(arg: &str) -> Result<Duration> {
    let seconds = arg.parse()?;
    if seconds < 5 {
        bail!("must not be less than 5")
    } else {
        Ok(Duration::from_secs(seconds))
    }
}

/// Backend service hosting a shared photo album
#[derive(Debug, Copy, Clone, PartialEq, Eq, PartialOrd, Ord, ValueEnum)]
pub enum Backend {
    /// detect the backend type automatically
    Auto,
    /// Synology Photos
    Synology,
    /// Immich
    Immich,
}

/// Slideshow ordering
#[derive(Debug, Copy, Clone, PartialEq, Eq, PartialOrd, Ord, ValueEnum)]
pub enum Order {
    /// by photo shooting date in ascending order (older first)
    ByDate,
    /// by photo file name in ascending order
    ByName,
    /// randomly
    Random,
    /// by photo shooting date in descending order (newer first)
    ByDateDescending,
    /// by photo file name in descending order
    ByNameDescending,
}

/// Transition to next photo effect
#[derive(Debug, Copy, Clone, PartialEq, Eq, PartialOrd, Ord, ValueEnum)]
pub enum Transition {
    /// Crossfade (or cross dissolve)
    Crossfade,
    /// Fade out to black and in to next photo
    FadeToBlack,
    /// Disable transition effect
    None,
}

/// Background fill effect
#[derive(Debug, Copy, Clone, PartialEq, Eq, PartialOrd, Ord, ValueEnum)]
pub enum Background {
    /// Blur the photo
    Blur,
    /// Disable background (black)
    None,
}
const ROTATIONS: [&str; 4] = ["0", "90", "180", "270"];

/// Screen rotation in degrees
#[derive(Debug, Copy, Clone)]
pub enum Rotation {
    /// 0°
    D0,
    /// 90°
    D90,
    /// 180°
    D180,
    /// 270°
    D270,
}

impl From<String> for Rotation {
    fn from(value: String) -> Self {
        match value.as_str() {
            "0" => Rotation::D0,
            "90" => Rotation::D90,
            "180" => Rotation::D180,
            "270" => Rotation::D270,
            _ => panic!(),
        }
    }
}

/// Requested size of source photo to fetch from Synology Photos
#[derive(Debug, Copy, Clone, PartialEq, Eq, PartialOrd, Ord, ValueEnum)]
pub enum SourceSize {
    /// small (360x240)
    S,
    /// medium (481x320)
    M,
    /// large (1922x1280)
    L,
}

#[test]
fn verify_cli() {
    use clap::CommandFactory;
    Cli::command().debug_assert()
}
