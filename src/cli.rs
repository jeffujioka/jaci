//! The `senna` command line: its options, its commands and how their errors
//! reach the user.

use std::env;
use std::error::Error;
use std::fmt;
use std::fs;
use std::io::{self, IsTerminal, Write as _};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread;
use std::time::Duration;

use clap::builder::PossibleValue;
use clap::builder::styling::{AnsiColor, Effects, Style, Styles};
use clap::{ArgAction, Args, Parser, Subcommand, ValueEnum};

use crate::art_file::{self, Art, ArtFileError};
use crate::atomic_file;
use crate::cache::{self, CacheError};
use crate::compose::{self, Layout, Pane};
use crate::config::{self, Config, ConfigError, Encode};
use crate::image_input::{self, ImageInputError};
use crate::init::{self, InitError, Settings};
use crate::named::Named;
use crate::palette;
use crate::render::{self, AsciiStyle, Charset, Mode};
use crate::saved_image::{self, SaveError};
use crate::size::{self, Fit, Sizing, TooLarge};
use crate::sized_art::{self, SizedArtError};
use crate::sysinfo::StaticVariable::{self, Cpu, Gpu};
use crate::text;

/// Follows every error senna reports.
const HELP_LINE: &str = "Run 'senna --help' or 'senna init --help' for more details.";
const SPINNER_FRAMES: [char; 4] = ['|', '/', '-', '\\'];
const SPINNER_INTERVAL: Duration = Duration::from_millis(100);
/// A command's own help: its full text, set as `before_help`, takes the place
/// of the one-line `about` the command list shows.
const COMMAND_HELP_TEMPLATE: &str =
    "{before-help}{usage-heading} {usage}\n\n{all-args}{after-help}";
/// The narrowest help that shows the ascii style samples, each style's art
/// of `src/help_samples`: their 80 columns, the 12 columns that indent the
/// lines under a value's entry and the space before each art line.
const SAMPLE_HELP_WIDTH: usize = 93;
/// The help's colours, Docker's scheme: bold headings, commands and options
/// in bold cyan, placeholders in green.
const HELP_STYLES: Styles = Styles::styled()
    .header(Style::new().effects(Effects::BOLD))
    .usage(Style::new().effects(Effects::BOLD))
    .literal(AnsiColor::Cyan.on_default().effects(Effects::BOLD))
    .placeholder(AnsiColor::Green.on_default());

/// Encode images into 24-bit colour ANSI art and show them as a
/// shell-startup banner.
#[derive(Debug, Parser)]
#[command(
    name = "senna",
    version,
    max_term_width = 120,
    styles = HELP_STYLES,
    after_help = "Run 'senna COMMAND --help' for more information on a command."
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    #[command(
        about = "Encode an image into an art file",
        disable_help_flag = true,
        help_template = COMMAND_HELP_TEMPLATE,
        before_help = "Encode an image into an art file; without --output, also keep the \
                       image as the saved image and delete the sized art"
    )]
    Encode(EncodeArgs),
    #[command(
        about = "Write the system info cache",
        help_template = COMMAND_HELP_TEMPLATE,
        before_help = "Write the system info cache: the values of the static variables the \
                       config's text blocks use"
    )]
    Cache,
    #[command(
        about = "Show the art and text panel for the pane",
        disable_help_flag = true,
        help_template = COMMAND_HELP_TEMPLATE,
        before_help = "Show the art and the text panel laid out for the pane, when stdout is \
                       a terminal: the art sized from the saved image when there is one, \
                       else the art file"
    )]
    Banner(BannerArgs),
    #[command(
        about = "Set senna up from an image",
        disable_help_flag = true,
        help_template = COMMAND_HELP_TEMPLATE,
        before_help = "Set senna up: write the config, keep the image as the saved image, \
                       encode it into the art file and write the system info cache"
    )]
    Init(InitArgs),
}

/// The help flag of the commands with a thorough page: `-h` and `--help` both
/// print it, so neither one points to the other.
#[derive(Debug, Args)]
struct ThoroughHelp {
    /// Print help.
    #[arg(short, long, action = ArgAction::HelpLong)]
    help: Option<bool>,
}

/// `senna init`'s arguments.
#[derive(Debug, Args)]
struct InitArgs {
    /// The picture to set senna up with: the path of an image file, which is a grid of pixels, its
    /// coloured dots. PNG, JPEG, WebP, BMP, GIF (only its first frame) and TIFF files work; senna
    /// tells the format from what is inside the file, not from its name. Leave it out only with
    /// -i, which then asks for the path; with neither, init stops with an error.
    ///
    /// init turns the image into four files senna needs, all in the config folder: `senna` inside
    /// `$XDG_CONFIG_HOME` when that is set and not empty, else inside `~/.config`. They are the
    /// config file, `config.toml`, which holds your settings, written as `[section].key`, so
    /// `[encode].max_width` is the `max_width` key in the `[encode]` section; the art file,
    /// `art.ansi`, a text file with one line per row of characters, each coloured with ANSI
    /// escape codes, which are short codes a terminal reads as "switch to this colour" (senna
    /// uses 24-bit colour, meaning any of about 16 million colours); the saved image, a copy of
    /// your image, a PNG named `image.png`, shrunk to at most 120 pixels wide when it is wider
    /// (twice `[encode].max_width`, whose default is 60), which `senna banner` uses to make art
    /// that fits your terminal; and the system info cache, named `cache`, described next.
    ///
    /// The system info cache holds the values of the system details that the text beside the
    /// art shows and that rarely change, such as the host name, the operating system and the
    /// processor model. Looking them up can take a few seconds, so senna finds them once and
    /// keeps them there.
    image: Option<PathBuf>,
    /// Writes a short config file instead of the full one: only the `[banner].image` key, which
    /// names the art file, and one text block showing `Host: {hostname}`. The text panel is the
    /// text senna shows beside the art; a text block is one piece of it, set in the
    /// `[banner.text]` section, and `{hostname}` stands for your machine's name, which senna
    /// fills in. Pick it to start from the least and add what you want; every other setting then
    /// has its default, including those the art is made with (see -m and --ascii-style). It
    /// cannot be combined with -i, -m or --ascii-style.
    ///
    /// Without it, init writes the full config file: every key with its value and a comment line
    /// above it, and text blocks for the user and host, operating system, processor, graphics
    /// adapter, memory, disk, uptime, date, time and a row of dots, one for each colour of the
    /// art.
    #[arg(long, conflicts_with = "interactive")]
    minimal: bool,
    /// Asks you questions, one per line, instead of using the defaults, so you can shape the
    /// banner as you set it up. An empty answer takes the default shown in brackets, except the
    /// image path, which has no default. It asks for the image path when you gave none; for the
    /// render mode, which is what the art is drawn with (the choices are under -m), unless -m
    /// gives it; for the ascii style, which is how the ascii mode picks its characters (the
    /// choices are under --ascii-style), only when the mode is ascii and unless --ascii-style
    /// gives it; and for the width of the art in columns, one column being one character across
    /// (80 by default).
    ///
    /// Last it asks `Show <variable>? [Y/n]` for each of {hostname}, {os}, {cpu}, {gpu}, {ram},
    /// {disk} and {uptime}: placeholders that senna replaces in the text panel with your host
    /// name, operating system, processor, graphics adapter, memory used, disk space used and
    /// time since boot. Answering no leaves out the text blocks that need it. It cannot be
    /// combined with --minimal.
    #[arg(short, long)]
    interactive: bool,
    /// The render mode: what the art is drawn with. Pick ascii for ordinary text characters;
    /// pick halfblock, quadrant or braille to show more detail in the same number of columns.
    /// Default: ascii. init writes it as the `mode` key of the config file's `[encode]` section,
    /// so `senna encode` and `senna banner` use it afterwards, and draws the art file with it.
    ///
    /// A pixel is one dot of the image, and a cell is one place for a character on the
    /// terminal's grid of text; the entries below say how many pixels each mode shows in one
    /// cell. -i asks for the mode unless you give it here, and --minimal cannot be combined with
    /// it.
    #[arg(short, long, conflicts_with = "minimal")]
    mode: Option<Mode>,
    /// How ascii mode picks each character and what colour it draws it in; the other modes
    /// ignore it, so init stops with an error when you give a style with another mode. Choose it
    /// for the look: plain makes no change to the image, while the other three stretch its
    /// contrast, the gap between its darkest and brightest parts, which keeps dark images
    /// readable on a dark terminal. Default: bright.
    ///
    /// init writes it as the `ascii_style` key of the config file's `[encode]` section, so
    /// `senna encode` and `senna banner` use it afterwards, and draws the art file with it. The
    /// entries below say what each style does. -i asks for it, when the mode is ascii, unless
    /// you give it here, and --minimal cannot be combined with it.
    #[arg(long, value_name = "STYLE", conflicts_with = "minimal")]
    ascii_style: Option<AsciiStyle>,
    /// Replaces the config file without asking. Without it, when a config file already exists,
    /// init asks `Overwrite it? [y/N]` and stops with the file unchanged unless you answer y or
    /// yes. Pick it in a script, where nobody can answer, or when you are sure you want your
    /// settings replaced.
    ///
    /// The art file, the saved image and the system info cache are written anew either way.
    #[arg(short, long)]
    force: bool,
    #[command(flatten)]
    help: ThoroughHelp,
}

/// `senna banner`'s arguments.
#[derive(Debug, Args)]
struct BannerArgs {
    /// The art file to show: a text file of rows of characters, each coloured with ANSI escape
    /// codes, which are short codes a terminal reads as "switch to this colour", as `senna
    /// encode` writes it. Give it to show exactly that file instead of the sized art: art that
    /// senna makes for your terminal from the saved image, the copy of your image that `senna
    /// init` and `senna encode` keep.
    ///
    /// The config folder is where senna keeps its files: `senna` inside `$XDG_CONFIG_HOME` when
    /// that is set and not empty, else inside `~/.config`. In it are the config file,
    /// `config.toml`, whose settings are written as `[section].key`, so `[banner].image` is the
    /// `image` key in the `[banner]` section; the saved image, `image.png`; and the folder
    /// `sizes`, where the sized art is kept, the 16 shown most recently; the folder is created
    /// only when first needed.
    ///
    /// Default: the sized art when there is a saved image and senna can read the size of your
    /// terminal, else the file `[banner].image` names, else `art.ansi` in the config folder,
    /// which must exist. The sized art is made for the pane, the part of your terminal window
    /// that the banner is printed in, the whole window or a split of it. The text panel is the
    /// lines of text beside the art, which the text blocks in the `[banner.text]` section of
    /// the config file make.
    /// The sized art is the widest, from `[encode].min_width` (20) to `[encode].max_width` (60)
    /// columns, that fits the pane in the first of these ways: the art with the text panel
    /// beside it, the text panel below the art, the art alone, or the text panel alone.
    ///
    /// When the output is not a terminal, as when it is piped to another command or written to
    /// a file, `senna banner` does nothing at all, the cache refresh included.
    art: Option<PathBuf>,
    /// Writes the system info cache before showing the banner, as `senna cache` does. The cache
    /// is the file `cache` in the config folder: the values of the system details that the text
    /// panel shows and that rarely change, such as the host name, the operating system and the
    /// processor model, which senna looks up once, because that can take a few seconds, instead
    /// of at every banner. Pick it after something it holds has changed, so the banner shows the
    /// new values.
    ///
    /// Without it, the banner uses the values already in the cache. With it, a missing cache is
    /// created too, and only the details that your text blocks use are written. When the output
    /// is not a terminal, `senna banner` does nothing at all, so it refreshes nothing either.
    #[arg(long)]
    refresh_cache: bool,
    #[command(flatten)]
    help: ThoroughHelp,
}

/// `senna encode`'s arguments, each `None` or `false` when not given.
#[derive(Debug, Args)]
struct EncodeArgs {
    /// The picture to turn into art: the path of an image file, which is a grid of pixels, its
    /// coloured dots. PNG, JPEG, WebP, BMP, GIF (only its first frame) and TIFF files work; senna
    /// tells the format from what is inside the file, not from its name. Parts of the image that
    /// are fully transparent stay empty in the art.
    ///
    /// The art is written to an art file: a text file with one line per row of characters, each
    /// coloured with ANSI escape codes, which are short codes a terminal reads as "switch to
    /// this colour". senna uses 24-bit colour, meaning any of about 16 million colours, and
    /// shrinks or enlarges the image's grid of pixels to the size of the art.
    image: PathBuf,
    /// The art file to write; folders missing from its path are created, and an existing file
    /// is replaced. Pick it to put the art where you want it, for example to share it or to
    /// try settings without touching your banner. Without -o, senna writes the art where your
    /// banner reads it, as the next paragraphs explain.
    ///
    /// The config folder is where senna keeps its files: `senna` inside `$XDG_CONFIG_HOME` when
    /// that is set, else inside `~/.config`; an empty `$XDG_CONFIG_HOME` counts as not set. In
    /// it, the config file, `config.toml`, holds your settings, each written as
    /// `[section].key`, so `[encode].width` is the `width` key in the `[encode]` section.
    /// Default: the file that `[banner].image` names in the config file, else `art.ansi` in the
    /// config folder.
    ///
    /// With -o, senna writes only that file and leaves the saved image and the sized art alone.
    /// Without it, senna also keeps your image as the saved image and deletes the sized art. The
    /// saved image is a copy of your image, a PNG named `image.png` in the config folder, shrunk
    /// to at most 120 pixels wide when it is wider (twice `[encode].max_width`, whose default
    /// is 60). The sized art is the set of art files, one for each width, that `senna banner`
    /// makes from the saved image; deleting it makes `senna banner` write them again from the
    /// new image.
    #[arg(short, long, value_name = "FILE")]
    output: Option<PathBuf>,
    /// What the art is drawn with. Pick ascii for ordinary text characters; pick halfblock,
    /// quadrant or braille to show more detail in the same number of columns, because each of
    /// their characters stands for more of the image. Default: the `mode` key of `[encode]` in
    /// the config file, else ascii.
    ///
    /// A cell is one place for a character on the terminal's grid of text, and the art has one
    /// character in each cell. The modes differ in how many pixels one cell shows, as the
    /// entries below say.
    #[arg(short, long)]
    mode: Option<Mode>,
    /// How ascii mode picks each character and what colour it draws it in; the other modes
    /// ignore it. Choose it for the look: plain makes no change to the image, while the other
    /// three stretch its contrast, the gap between its darkest and brightest parts, and
    /// brighten the characters, which keeps dark images readable on a dark terminal. Default:
    /// the `ascii_style` key of `[encode]`, else bright.
    ///
    /// The stretching measures the image's darkest and brightest level without the 2 % darkest
    /// and the 2 % brightest pixels, so a few extreme pixels cannot flatten the rest. Those
    /// limits are called the 2nd and 98th percentile: the level that 2 % of the pixels fall
    /// below, and the level that 98 % fall below.
    #[arg(long, value_name = "STYLE")]
    ascii_style: Option<AsciiStyle>,
    /// How wide the art is, in columns: one column is one character cell across. Pick it to fit
    /// the terminal window, or the split of it, that the art will be shown in; the height
    /// follows from the image's shape and --ratio, so the picture keeps its proportions.
    ///
    /// Default: the `width` key of `[encode]`, else 80. It must be at least 1 and cannot be
    /// combined with --scale; --full and --auto, when given, win over it.
    #[arg(
        short,
        long,
        value_name = "COLUMNS",
        value_parser = clap::value_parser!(u32).range(1..),
        conflicts_with = "scale"
    )]
    width: Option<u32>,
    /// The art's width as a percentage of the --full width, for a width relative to the image
    /// instead of a fixed number of columns: 50 is half, 100 is the full width, 200 is twice.
    ///
    /// The --full width is one column for each cell's worth of image pixels across: 1 pixel in
    /// ascii and halfblock modes, 2 in quadrant and braille modes. The result is rounded to
    /// whole columns, at least 1. There is no default for this option: without -s, -w, --full
    /// or --auto the width is the `width` key of `[encode]`, else 80. It cannot be combined
    /// with --width.
    #[arg(
        short,
        long,
        value_name = "PERCENT",
        value_parser = clap::value_parser!(u32).range(1..)
    )]
    scale: Option<u32>,
    /// Makes the art as wide as the image allows: one column for each cell's width of pixels
    /// across the image, so an image 400 pixels wide gives 400 columns in ascii and halfblock
    /// modes and 200 in quadrant and braille modes. Pick it to keep all the detail of the
    /// image; the art can be much wider than your terminal.
    ///
    /// Art whose grid would hold more than 2^25 (about 33.5 million) pixels is refused as too
    /// large. Off by default; it wins over --auto, --width, --scale and the config file's width.
    #[arg(long)]
    full: bool,
    /// Makes the art as wide as the terminal senna runs in, so it fills the window or its split.
    /// senna measures the terminal its output goes to, else the one its error output goes to,
    /// else the one its input comes from; if none of them is a terminal, it stops with an error.
    ///
    /// Off by default. It wins over --width, --scale and the config file's width, but --full
    /// wins over it.
    #[arg(long)]
    auto: bool,
    /// How wide one character is compared with how tall it is, as a number above 0. senna needs
    /// it to choose the number of rows: rows = columns × image height ÷ image width × ratio,
    /// rounded to whole rows, at least 1, so the art keeps the image's proportions.
    ///
    /// The default 0.5 means a character half as wide as it is tall. Change it if the art looks
    /// stretched or squashed in your terminal's font: a larger number makes it taller, a
    /// smaller one shorter. Default: the `ratio` key of `[encode]`, else 0.5.
    #[arg(long, value_parser = parse_ratio)]
    ratio: Option<f64>,
    /// The characters ascii mode draws with, written as text from the darkest to the
    /// brightest: dark parts of the image get characters from the start, bright parts from the
    /// end, in proportion to the length of the text. Pick it to give the art your own look,
    /// such as a few bold symbols; a space is blank.
    ///
    /// It needs at least one character, and the other modes ignore it. Default: the `charset`
    /// key of `[encode]`, else the ascii style's own: for plain, bright and tinted ten
    /// characters, a space and then `.:-=+*#%@`, and for dense 70 characters.
    #[arg(long, value_parser = parse_charset)]
    charset: Option<Charset>,
    #[command(flatten)]
    help: ThoroughHelp,
}

impl ValueEnum for Mode {
    fn value_variants<'a>() -> &'a [Self] {
        Self::ALL
    }

    fn to_possible_value(&self) -> Option<PossibleValue> {
        let help = match self {
            Self::Ascii => {
                "One pixel per character: each pixel's brightness picks the character \
                 from a set of characters running from the darkest to the brightest, \
                 ` .:-=+*#%@` unless you choose another."
            }
            Self::Halfblock => {
                "Each character cell shows two pixels stacked: the character ▀ is \
                 drawn in the colour of the top pixel, over a background in the colour \
                 of the bottom pixel. A cell has two colours and twice the vertical \
                 detail of ascii."
            }
            Self::Quadrant => {
                "Each character cell shows a block of 2x2 pixels, drawn with block \
                 characters such as ▚ in two colours per cell, a foreground and a \
                 background: two pixels across as well as two down."
            }
            Self::Braille => {
                "Each character cell shows a block of 2 pixels across and 4 down, drawn \
                 with braille characters such as ⣿ in one average colour per cell. It \
                 draws the finest shapes, but a cell has no second colour."
            }
        };
        Some(PossibleValue::new(self.name()).help(help))
    }
}

impl ValueEnum for AsciiStyle {
    fn value_variants<'a>() -> &'a [Self] {
        Self::ALL
    }

    fn to_possible_value(&self) -> Option<PossibleValue> {
        let (help, sample) = match self {
            Self::Plain => (
                "The character is picked by the pixel's brightness and drawn in the \
                 pixel's own colour, with no change to the image's contrast or \
                 brightness. Dark parts of the image can therefore be hard to see on a \
                 dark terminal.",
                include_str!("help_samples/plain.ansi"),
            ),
            Self::Bright => (
                "Stretches the contrast of the image between its darkest and brightest \
                 parts, leaving out the darkest and brightest 2 % of the pixels (the \
                 2nd and 98th percentile), and lifts each character in brightness. \
                 Each character keeps the colour of its pixel.",
                include_str!("help_samples/bright.ansi"),
            ),
            Self::Dense => (
                "As bright, but picks each character from a set of 70 characters \
                 instead of 10, so the steps between light and dark are finer and the \
                 shading is smoother. --charset replaces the set.",
                include_str!("help_samples/dense.ansi"),
            ),
            Self::Tinted => (
                "As bright, but the cell behind each character is filled with a dim \
                 background: the colour of its pixel at 40 % of its strength. The \
                 characters themselves are drawn as in bright, on top of that \
                 background.",
                include_str!("help_samples/tinted.ansi"),
            ),
        };
        // Art lines cannot wrap: a narrower help leaves the sample out.
        let mut help = help.to_owned();
        if help_width() >= SAMPLE_HELP_WIDTH {
            help.push('\n');
            // clap's wrap_help counts a newline that stands alone between two
            // escapes as part of the line before it, so the art's lines would
            // add up and wrap; a space right after each newline starts a new
            // line for it, and indents the art one column more.
            for line in sample.lines() {
                help.push_str("\n ");
                help.push_str(line);
            }
        }
        Some(PossibleValue::new(self.name()).help(help))
    }
}

/// The width clap wraps the help at, below its `max_term_width`: the
/// terminal's, else `COLUMNS`, else 100, as clap's `wrap_help` finds it.
fn help_width() -> usize {
    terminal_size::terminal_size()
        .map(|(width, _)| usize::from(width.0))
        .or_else(|| env::var("COLUMNS").ok()?.parse().ok())
        .unwrap_or(100)
}

/// A finite number above 0.
fn parse_ratio(text: &str) -> Result<f64, String> {
    text.parse::<f64>()
        .ok()
        .filter(|&ratio| size::valid_ratio(ratio))
        .ok_or_else(|| "must be a number above 0".to_owned())
}

/// Text of at least one character.
fn parse_charset(text: &str) -> Result<Charset, String> {
    Charset::new(text).ok_or_else(|| "must be text of at least one character".to_owned())
}

/// An error senna reports: its message, then the help line, on stderr and
/// exit 1.
#[derive(Debug)]
enum CliError {
    NoHome,
    Config(ConfigError),
    NoTerminal,
    Image(ImageInputError),
    Size(TooLarge),
    Write {
        path: PathBuf,
        source: io::Error,
    },
    Cache(CacheError),
    SizedArt(SizedArtError),
    Art(ArtFileError),
    Print(io::Error),
    Init(InitError),
    SavedImage(SaveError),
    /// Neither the art file nor the cache exists.
    FirstTime,
    /// The art file does not exist.
    NoArt,
    /// The cache does not exist or lacks a static variable the config uses.
    NoCache,
}

impl fmt::Display for CliError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoHome => f.write_str("senna: cannot find the home folder; set HOME"),
            Self::Config(error) => error.fmt(f),
            Self::NoTerminal => f.write_str("senna: --auto needs a terminal to measure"),
            Self::Image(error) => error.fmt(f),
            Self::Size(error) => error.fmt(f),
            Self::Write { path, source } => {
                write!(
                    f,
                    "senna: cannot write art file {}: {source}",
                    path.display()
                )
            }
            Self::Cache(error) => error.fmt(f),
            Self::SizedArt(error) => error.fmt(f),
            Self::Art(error) => error.fmt(f),
            Self::Print(source) => write!(f, "senna: cannot print the banner: {source}"),
            Self::Init(error) => error.fmt(f),
            Self::SavedImage(error) => error.fmt(f),
            Self::FirstTime => f.write_str(
                "First time? Welcome! senna needs a quick setup — run 'senna init' and you're good to go.",
            ),
            Self::NoArt => f.write_str(
                "Your banner needs an image! Run 'senna encode <image>' to turn one into terminal art.",
            ),
            Self::NoCache => f.write_str("Almost there! Run 'senna cache' to finish setting up."),
        }
    }
}

impl Error for CliError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::NoHome | Self::NoTerminal | Self::FirstTime | Self::NoArt | Self::NoCache => None,
            Self::Size(error) => error.source(),
            Self::Config(error) => error.source(),
            Self::Image(error) => error.source(),
            Self::Write { source, .. } | Self::Print(source) => Some(source),
            Self::Cache(error) => error.source(),
            Self::SizedArt(error) => error.source(),
            Self::Art(error) => error.source(),
            Self::Init(error) => error.source(),
            Self::SavedImage(error) => error.source(),
        }
    }
}

impl From<ConfigError> for CliError {
    fn from(error: ConfigError) -> Self {
        Self::Config(error)
    }
}

impl From<InitError> for CliError {
    fn from(error: InitError) -> Self {
        Self::Init(error)
    }
}

impl From<ImageInputError> for CliError {
    fn from(error: ImageInputError) -> Self {
        Self::Image(error)
    }
}

impl From<TooLarge> for CliError {
    fn from(error: TooLarge) -> Self {
        Self::Size(error)
    }
}

impl From<CacheError> for CliError {
    fn from(error: CacheError) -> Self {
        Self::Cache(error)
    }
}

impl From<ArtFileError> for CliError {
    fn from(error: ArtFileError) -> Self {
        Self::Art(error)
    }
}

impl From<SaveError> for CliError {
    fn from(error: SaveError) -> Self {
        Self::SavedImage(error)
    }
}

impl From<SizedArtError> for CliError {
    fn from(error: SizedArtError) -> Self {
        Self::SizedArt(error)
    }
}

/// Runs senna with the process's arguments and environment. A usage error
/// exits 2 through clap; an error senna reports prints its message and the
/// help line on stderr and exits 1.
pub fn main() -> ExitCode {
    let cli = Cli::parse();
    match run(cli) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}\n{HELP_LINE}");
            ExitCode::FAILURE
        }
    }
}

fn run(cli: Cli) -> Result<(), CliError> {
    // A banner outside a terminal does nothing at all (D36).
    if matches!(cli.command, Command::Banner(_)) && !io::stdout().is_terminal() {
        return Ok(());
    }
    let home = env::home_dir().ok_or(CliError::NoHome)?;
    let folder = config::folder(env::var_os("XDG_CONFIG_HOME").as_deref(), &home);
    match cli.command {
        Command::Encode(args) => {
            with_spinner(|| encode(&args, &config::load(&folder, &home)?, &folder))
        }
        Command::Cache => Ok(cache::refresh(
            &config::load(&folder, &home)?,
            &folder.join(cache::FILE_NAME),
            StaticVariable::resolve,
        )?),
        Command::Banner(args) => banner(&args, &config::load(&folder, &home)?, &folder),
        Command::Init(args) => init(args, &folder, &home),
    }
}

/// Sets senna up: asks what it has to on stdout and stdin, reading the image
/// as soon as its path is known, fits it with the settings the config will
/// hold, then writes the config, the art file encoded as `senna encode`
/// encodes with the written config, the saved image and the cache.
fn init(args: InitArgs, folder: &Path, home: &Path) -> Result<(), CliError> {
    // Options that disagree stop init before it asks anything (D3).
    let option_settings = Settings::from_options(args.mode, args.ascii_style)?;
    if args.image.is_none() && !args.interactive {
        return Err(InitError::NoImage.into());
    }
    let config_path = folder.join(config::FILE_NAME);
    // Every check runs before any file is written, so an unreadable image, or
    // one too large for the settings, writes none (D38). The image is read
    // before the settings are asked, so a wrong path stops init at once.
    let (image, settings) = {
        let mut input = io::stdin().lock();
        let mut output = io::stdout().lock();
        // Any entry counts, a dangling symlink too: the write would replace
        // the file it names, unless `--force` already answers the question.
        if !args.force && fs::symlink_metadata(&config_path).is_ok() {
            init::confirm_overwrite(&mut input, &mut output, &config_path)?;
        }
        // Without an image, the check above leaves only interactive init.
        let image_path = match args.image {
            Some(image) => image,
            None => init::ask_image(&mut input, &mut output, home)?,
        };
        let image = image_input::read(&image_path)?;
        let settings = if args.interactive {
            init::ask_settings(&mut input, &mut output, args.mode, args.ascii_style)?
        } else {
            option_settings
        };
        (image, settings)
    };
    // `--minimal` leaves the `[encode]` keys out, and as it rules out `-i`,
    // `--mode` and `--ascii-style`, its settings are the defaults.
    let encode = settings.encode();
    let fit = size::fit(&image, encode.mode, &config_sizing(&encode))?;
    let art = init::image_value(&folder.join(config::DEFAULT_IMAGE), home)?;
    // The `{cpu}` and `{gpu}` values the full config's blocks were chosen
    // with, if it needed them, reused for the cache (D12).
    let mut cpu_and_gpu = None;
    let text = if args.minimal {
        init::minimal(&art)
    } else {
        init::full(&art, &settings, || {
            let (cpu, gpu) = cpu_and_gpu.insert((Cpu.resolve(), Gpu.resolve()));
            (cpu.as_str(), gpu.as_str())
        })
    };
    atomic_file::write(&config_path, text.as_bytes()).map_err(|source| InitError::Write {
        path: config_path,
        source,
    })?;
    let config = config::load(folder, home)?;
    debug_assert_eq!(config.encode, encode, "the config holds the settings");
    write_art(
        &fit,
        encode.mode,
        encode.ascii_style,
        encode.charset.as_ref(),
        &config.banner.image,
    )?;
    saved_image::write(folder, &image, config.encode.max_width)?;
    let (mut cpu, mut gpu) = cpu_and_gpu.unzip();
    Ok(cache::refresh(
        &config,
        &folder.join(cache::FILE_NAME),
        |variable| {
            match variable {
                Cpu => cpu.take(),
                Gpu => gpu.take(),
                _ => None,
            }
            .unwrap_or_else(|| variable.resolve())
        },
    )?)
}

/// Prints the art beside the text panel, laid out for the pane, after
/// refreshing the cache when asked to and checking that the art file and
/// every static variable the config uses are there. With a saved image and
/// no art file given, the art is the sized art at the layout's width.
fn banner(args: &BannerArgs, config: &Config, folder: &Path) -> Result<(), CliError> {
    let cache_path = folder.join(cache::FILE_NAME);
    if args.refresh_cache {
        cache::refresh(config, &cache_path, StaticVariable::resolve)?;
    }
    let art = match art_file::read(args.art.as_deref().unwrap_or(&config.banner.image)) {
        Ok(art) => Some(art),
        Err(error) if error.is_missing() => None,
        Err(error) => return Err(error.into()),
    };
    let (art, cache) = match (art, cache::read(&cache_path)?) {
        (None, None) => return Err(CliError::FirstTime),
        (None, Some(_)) => return Err(CliError::NoArt),
        (Some(_), None) => return Err(CliError::NoCache),
        (Some(art), Some(cache)) => (art, cache),
    };
    if cache::used_variables(config)
        .into_iter()
        .any(|variable| cache.get(variable).is_none())
    {
        return Err(CliError::NoCache);
    }
    let text = &config.banner.text;
    // The terminal senna runs in: stdout, which the check above found to be
    // one. A size that cannot be read, or reads 0 columns or 0 rows, leaves
    // no pane.
    let size = terminal_size::terminal_size()
        .map(|(columns, rows)| (usize::from(columns.0), usize::from(rows.0)));
    let pane = size
        .filter(|&(columns, rows)| columns > 0 && rows > 0)
        .map(|(columns, rows)| Pane { columns, rows });
    // Without a pane or a saved image, or with an art file given, the art
    // file shows as it is (D10).
    let image = match pane {
        Some(_) if args.art.is_none() => saved_image::dimensions(folder)?,
        _ => None,
    };
    let rows = match pane.zip(image) {
        Some((pane, image)) => {
            // The blocks resolve once, for a panel as wide as the pane, and
            // their lines pick the layout, so their commands run even when
            // the art then shows alone (D6).
            let lines = text::resolve(text, &cache, &palette::of(&art), pane.columns);
            let layout =
                compose::layout(pane, &config.encode, config.banner.padding, image, &lines);
            let shown = match layout {
                Layout::SideBySide { art_columns, .. }
                | Layout::PanelBelow { art_columns, .. }
                | Layout::ArtAlone { art_columns } => Some(sized(config, folder, art_columns)?),
                Layout::PanelAlone { .. } => None,
            };
            compose::rows(
                layout,
                shown.as_ref().map_or(&[], Art::rows),
                &lines,
                text.align,
                text.valign,
            )
        }
        None => {
            // Without a size to read the art shows alone.
            let width = size.map_or(0, |(columns, _rows)| columns);
            let panel = compose::panel_width(art.columns(), config.banner.padding, width);
            // With no panel to show the text in, no block resolves and so
            // no command runs.
            let lines = match panel {
                Some(panel) => text::resolve(text, &cache, &palette::of(&art), panel.width()),
                None => Vec::new(),
            };
            compose::banner(
                art.rows(),
                art.columns(),
                &lines,
                panel,
                text.align,
                text.valign,
            )
        }
    };
    let mut output = String::new();
    for row in rows {
        output.push_str(&row);
        output.push('\n');
    }
    io::stdout()
        .lock()
        .write_all(output.as_bytes())
        .map_err(CliError::Print)
}

/// The sized art `columns` wide in `folder`, written when missing from the
/// saved image as `senna encode -w <columns>` writes it with `config`'s
/// `[encode]` settings.
fn sized(config: &Config, folder: &Path, columns: usize) -> Result<Art, CliError> {
    let encode = &config.encode;
    let columns =
        u32::try_from(columns).expect("the layout picks a width within [encode]'s limits");
    sized_art::show(folder, encode, columns, |path| {
        let image = image_input::read(folder.join(saved_image::FILE_NAME))?;
        let sizing = Sizing {
            width: Some(columns),
            ..config_sizing(encode)
        };
        let fit = size::fit(&image, encode.mode, &sizing)?;
        write_art(
            &fit,
            encode.mode,
            encode.ascii_style,
            encode.charset.as_ref(),
            path,
        )
    })
}

/// Encodes `args.image` into an art file, the config filling in what the
/// options leave out. Without `-o` it also writes the saved image in
/// `folder`.
fn encode(args: &EncodeArgs, config: &Config, folder: &Path) -> Result<(), CliError> {
    // The terminal senna runs in: stdout, else stderr, else stdin (D32).
    let auto = if args.auto {
        let (columns, _rows) = terminal_size::terminal_size().ok_or(CliError::NoTerminal)?;
        Some(columns.0)
    } else {
        None
    };
    let image = image_input::read(&args.image)?;
    let sizing = Sizing {
        full: args.full,
        auto,
        width: args.width,
        scale: args.scale,
        ratio: args.ratio,
        ..config_sizing(&config.encode)
    };
    let mode = args.mode.unwrap_or(config.encode.mode);
    let fit = size::fit(&image, mode, &sizing)?;
    write_art(
        &fit,
        mode,
        args.ascii_style.unwrap_or(config.encode.ascii_style),
        args.charset.as_ref().or(config.encode.charset.as_ref()),
        args.output.as_deref().unwrap_or(&config.banner.image),
    )?;
    // `-o` writes an art file aside, leaving the banner's saved image and
    // sized art alone.
    if args.output.is_none() {
        saved_image::write(folder, &image, config.encode.max_width)?;
    }
    Ok(())
}

/// The sizing the `[encode]` keys give, with no options.
fn config_sizing(encode: &Encode) -> Sizing {
    Sizing {
        config_width: Some(encode.width),
        config_ratio: Some(encode.ratio),
        ..Sizing::default()
    }
}

/// Renders `fit`, fitted in `mode`, and writes the art file at `path`. Ascii
/// is drawn in `style` with `charset`, or without one with the style's own.
fn write_art(
    fit: &Fit<'_>,
    mode: Mode,
    style: AsciiStyle,
    charset: Option<&Charset>,
    path: &Path,
) -> Result<(), CliError> {
    let rows = match mode {
        Mode::Ascii => match charset {
            Some(charset) => render::ascii(&fit.image, style, charset),
            None => render::ascii(&fit.image, style, &style.charset()),
        },
        Mode::Halfblock => render::halfblock(&fit.image),
        Mode::Quadrant => render::quadrant(&fit.image),
        Mode::Braille => render::braille(&fit.image),
    };
    art_file::write(path, &rows).map_err(|source| CliError::Write {
        path: path.to_path_buf(),
        source,
    })
}

/// Runs `work` with a progress spinner on stdout while stdout is a terminal,
/// erasing it before returning.
fn with_spinner<T>(work: impl FnOnce() -> T) -> T {
    if !io::stdout().is_terminal() {
        return work();
    }
    let (stop, stopped) = mpsc::channel::<()>();
    thread::scope(|scope| {
        scope.spawn(move || spin(&stopped));
        let result = work();
        drop(stop);
        result
    })
}

/// Draws spinner frames on stdout until `stopped`'s sender is dropped, then
/// erases the spinner. The spinner is decoration only, so a failed write to
/// the terminal is ignored rather than turned into an error.
fn spin(stopped: &Receiver<()>) {
    let mut stdout = io::stdout();
    for frame in SPINNER_FRAMES.iter().cycle() {
        let _ = write!(stdout, "\r{frame}");
        let _ = stdout.flush();
        if stopped.recv_timeout(SPINNER_INTERVAL) != Err(RecvTimeoutError::Timeout) {
            break;
        }
    }
    let _ = write!(stdout, "\r \r");
    let _ = stdout.flush();
}
