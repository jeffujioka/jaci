//! The help output of `senna`: its texts, its colours and how it wraps at the terminal width.

mod common;

use std::fs;

use common::{Env, in_terminal_sized, one_line, plain, stdout};

/// The longest line of `text`, in characters.
fn longest_line(text: &str) -> usize {
    text.lines().map(|line| line.chars().count()).max().unwrap()
}

/// Whether `text` holds an SGR escape that sets a foreground colour: 30-37,
/// 90-97 or the extended 38.
fn has_foreground_colour(text: &str) -> bool {
    text.split("\x1b[").skip(1).any(|rest| {
        let end = rest.find(|c: char| !(c.is_ascii_digit() || c == ';'));
        end.is_some_and(|end| {
            rest.as_bytes()[end] == b'm'
                && rest[..end]
                    .split(';')
                    .filter_map(|code| code.parse::<u8>().ok())
                    .any(|code| matches!(code, 30..=37 | 38 | 90..=97))
        })
    })
}

/// `senna encode --help` on a terminal `columns` wide with `NO_COLOR` set.
fn encode_help_in_terminal(columns: u16) -> String {
    let env = Env::new();
    let mut command = env.command(&["encode", "--help"]);
    command.env("NO_COLOR", "1");
    let run = in_terminal_sized(command, columns, 40);
    assert!(run.status.success(), "{run:?}");
    run.stdout
}

#[test]
fn piped_help_wraps_at_100_columns() {
    let output = Env::new().senna(&["encode", "--help"]);
    assert!(output.status.success());
    let help = stdout(&output);

    assert!(longest_line(&help) <= 100, "{help}");
    let text = one_line(&help);
    for description in [
        "Default: the file that `[banner].image` names in the config file, else `art.ansi` in the config folder.",
        "Default: the `mode` key of `[encode]` in the config file, else ascii.",
        "Default: the `ascii_style` key of `[encode]`, else bright.",
        "Default: the `charset` key of `[encode]`, else the ascii style's own",
    ] {
        assert!(text.contains(description), "{description}\n{help}");
    }
}

#[test]
fn narrow_terminal_help_wraps_at_its_width() {
    let help = encode_help_in_terminal(60);

    assert!(longest_line(&help) <= 60, "{help}");
}

#[test]
fn wide_terminal_help_wraps_at_120_columns() {
    let help = encode_help_in_terminal(200);

    assert!(longest_line(&help) <= 120, "{help}");
    assert!(longest_line(&help) > 100, "{help}");
}

#[test]
fn root_help_lists_short_summaries() {
    let output = Env::new().senna(&["--help"]);
    assert!(output.status.success());
    let help = stdout(&output);

    let lines: Vec<&str> = help.lines().collect();
    let listed = |line: &&str| {
        ["encode", "cache", "banner", "init"]
            .iter()
            .any(|name| line.trim_start().starts_with(name))
    };
    for (name, summary) in [
        ("encode", "Encode an image into an art file"),
        ("cache", "Write the system info cache"),
        ("banner", "Show the art and text panel for the pane"),
        ("init", "Set senna up from an image"),
    ] {
        let at = lines
            .iter()
            .position(|line| line.trim_start().starts_with(name) && line.contains(summary))
            .unwrap_or_else(|| panic!("no `{name}` line with `{summary}`\n{help}"));
        let next = lines[at + 1];
        assert!(
            next.trim().is_empty() || listed(&next) || next.trim_start().starts_with("help"),
            "`{name}` takes more than one line\n{help}"
        );
    }
    assert!(!help.contains("laid out for the pane"), "{help}");
}

#[test]
fn command_help_keeps_the_full_text() {
    let output = Env::new().senna(&["banner", "--help"]);
    assert!(output.status.success());
    let text = one_line(&stdout(&output));

    for phrase in [
        "laid out for the pane",
        "sized from the saved image",
        "instead of the sized art",
    ] {
        assert!(text.contains(phrase), "{phrase}\n{text}");
    }
}

#[test]
fn root_help_closes_with_the_footer() {
    let output = Env::new().senna(&["--help"]);
    assert!(output.status.success());
    let help = stdout(&output);

    let last = help.lines().rev().find(|line| !line.trim().is_empty());
    assert_eq!(
        last,
        Some("Run 'senna COMMAND --help' for more information on a command."),
        "{help}"
    );
}

#[test]
fn terminal_help_is_coloured() {
    let env = Env::new();
    let mut command = env.command(&["--help"]);
    command.env("TERM", "xterm-256color");
    let run = in_terminal_sized(command, 100, 40);
    assert!(run.status.success(), "{run:?}");

    assert!(has_foreground_colour(&run.stdout), "{:?}", run.stdout);
}

const RENDER_MODES: [&str; 4] = ["ascii", "halfblock", "quadrant", "braille"];
const ASCII_STYLES: [&str; 4] = ["plain", "bright", "dense", "tinted"];

/// Whether `line` starts a value's entry: indentation and a list dash left
/// out, it is `name` alone or `name:` and its text.
fn starts_entry(line: &str, name: &str) -> bool {
    let text = line.trim().trim_start_matches("- ").trim_start();
    text == name
        || text
            .strip_prefix(name)
            .is_some_and(|rest| rest.starts_with(':'))
}

/// The entry of `name` in `help`: its line and the lines under it up to the
/// next line a value of `values` starts or the next blank line.
fn entry<'a>(help: &'a str, name: &str, values: &[&str]) -> Vec<&'a str> {
    let lines: Vec<&str> = help.lines().collect();
    let starts: Vec<usize> = (0..lines.len())
        .filter(|&at| starts_entry(lines[at], name))
        .collect();
    assert_eq!(starts.len(), 1, "`{name}` must begin one line\n{help}");
    let from = starts[0];
    let mut entry = vec![lines[from]];
    for line in &lines[from + 1..] {
        if line.trim().is_empty() || values.iter().any(|value| starts_entry(line, value)) {
            break;
        }
        entry.push(line);
    }
    entry
}

/// Asserts that `help` has an entry of at least 3 lines for each of `names`
/// and returns those entries, in the order of `names`; the names are values
/// of `RENDER_MODES` or `ASCII_STYLES`.
fn entries_of<'a>(help: &'a str, names: &[&str]) -> Vec<Vec<&'a str>> {
    let all: Vec<&str> = RENDER_MODES.into_iter().chain(ASCII_STYLES).collect();
    names
        .iter()
        .map(|name| {
            let entry = entry(help, name, &all);
            assert!(
                entry.len() >= 3,
                "`{name}` entry is too short: {entry:?}\n{help}"
            );
            entry
        })
        .collect()
}

#[test]
fn each_render_mode_has_an_entry() {
    let output = Env::new().senna(&["encode", "--help"]);
    assert!(output.status.success());
    let help = stdout(&output);

    let entries = entries_of(&help, &RENDER_MODES);

    for (name, glyph) in [("halfblock", "▀"), ("quadrant", "▚"), ("braille", "⣿")] {
        let at = RENDER_MODES.iter().position(|mode| *mode == name).unwrap();
        assert!(
            entries[at].iter().any(|line| line.contains(glyph)),
            "`{name}` entry lacks {glyph}: {:?}",
            entries[at]
        );
    }
}

#[test]
fn each_ascii_style_has_an_entry() {
    let output = Env::new().senna(&["encode", "--help"]);
    assert!(output.status.success());
    let help = stdout(&output);

    entries_of(&help, &ASCII_STYLES);
}

#[test]
fn init_shows_the_same_value_entries() {
    let encode = stdout(&Env::new().senna(&["encode", "--help"]));
    let init = stdout(&Env::new().senna(&["init", "--help"]));
    let all: Vec<&str> = RENDER_MODES.into_iter().chain(ASCII_STYLES).collect();

    assert_eq!(entries_of(&init, &all), entries_of(&encode, &all));
}

#[test]
fn dash_h_prints_the_same_page_as_dash_dash_help() {
    for command in ["encode", "init", "banner"] {
        let short = stdout(&Env::new().senna(&[command, "-h"]));
        let long = stdout(&Env::new().senna(&[command, "--help"]));

        assert!(!short.is_empty(), "`{command} -h` printed nothing");
        assert_eq!(short, long, "`{command}`: -h differs from --help");
    }

    let help = stdout(&Env::new().senna(&["encode", "-h"]));
    let lines: Vec<&str> = help.lines().collect();
    let options = lines.iter().position(|line| *line == "Options:").unwrap();
    let mut entries = 0;
    for at in options + 1..lines.len() {
        let indent = lines[at].len() - lines[at].trim_start().len();
        if matches!(indent, 2 | 6) && lines[at].trim_start().starts_with('-') {
            entries += 1;
            if at > options + 1 {
                assert!(
                    lines[at - 1].is_empty(),
                    "no blank line above `{}`\n{help}",
                    lines[at]
                );
            }
        }
    }
    assert!(entries >= 9, "{entries} option entries\n{help}");
}

/// The options and arguments `help` lists, each with the words of its entry
/// under its own line. An option starts at indent 2, or at indent 6 when it
/// has no short form, with `-`; an argument at indent 2 with `<` or, when it
/// is optional, `[`. Its entry runs to the next blank line. The value
/// entries are deeper.
fn explanation_lengths(help: &str) -> Vec<(&str, usize)> {
    let lines: Vec<&str> = help.lines().collect();
    (0..lines.len())
        .filter(|&at| {
            let text = lines[at].trim_start();
            match lines[at].len() - text.len() {
                2 => text.starts_with(['-', '<', '[']),
                6 => text.starts_with('-'),
                _ => false,
            }
        })
        .map(|at| {
            let words = lines[at + 1..]
                .iter()
                .take_while(|line| !line.trim().is_empty())
                .map(|line| line.split_whitespace().count())
                .sum();
            (lines[at].trim(), words)
        })
        .collect()
}

/// Asserts that `senna <command> --help` has exactly `expected` entries other
/// than `-h, --help`, each holding at least 20 words under its own line.
fn assert_every_entry_is_explained(command: &str, expected: usize) {
    let output = Env::new().senna(&[command, "--help"]);
    assert!(output.status.success());
    let help = stdout(&output);

    let entries: Vec<(&str, usize)> = explanation_lengths(&help)
        .into_iter()
        .filter(|(line, _)| !line.starts_with("-h, --help"))
        .collect();

    assert_eq!(entries.len(), expected, "{entries:?}\n{help}");
    for (line, words) in entries {
        assert!(words >= 20, "`{line}` has {words} words under it\n{help}");
    }
}

#[test]
fn every_encode_option_is_explained() {
    // <IMAGE> and the nine options other than -h.
    assert_every_entry_is_explained("encode", 10);
}

#[test]
fn every_init_option_is_explained() {
    // [IMAGE] and --minimal, -i, -m, --ascii-style and -f.
    assert_every_entry_is_explained("init", 6);
}

#[test]
fn every_banner_option_is_explained() {
    // [ART] and --refresh-cache.
    assert_every_entry_is_explained("banner", 2);
}

/// The narrowest help that shows the ascii style samples: their 80 columns
/// and the 13 columns that indent them, those of the lines under a value's
/// entry and one more.
const SAMPLE_HELP_WIDTH: u16 = 93;
/// The indent of the samples' lines in the help.
const SAMPLE_INDENT: &str = "             ";

/// The sample file of the ascii style `style`.
fn sample_path(style: &str) -> String {
    format!(
        "{}/src/help_samples/{style}.ansi",
        env!("CARGO_MANIFEST_DIR")
    )
}

/// Where the sample of `style` starts in `help` shown without colour, from
/// line `from` on: the index of the line that holds its first line, when
/// every line of it follows in order under the sample indent. Without
/// colour, the tinted sample reads as the bright one.
fn sample_at(help: &str, style: &str, from: usize) -> Option<usize> {
    let sample = plain(&fs::read_to_string(sample_path(style)).unwrap());
    let sample: Vec<String> = sample
        .lines()
        .map(|line| format!("{SAMPLE_INDENT}{line}").trim_end().to_owned())
        .collect();
    let lines: Vec<&str> = help.lines().map(str::trim_end).collect();
    (from..lines.len()).find(|&at| {
        lines.len() - at >= sample.len()
            && sample
                .iter()
                .zip(&lines[at..])
                .all(|(want, line)| want == line)
    })
}

/// The index of the line that starts the entry of `name` in `help`.
fn entry_at(help: &str, name: &str) -> usize {
    help.lines()
        .position(|line| starts_entry(line, name))
        .unwrap()
}

#[test]
fn each_ascii_style_shows_its_sample() {
    for command in ["encode", "init"] {
        let output = Env::new().senna(&[command, "--help"]);
        assert!(output.status.success());
        let help = stdout(&output);
        assert!(!help.contains('\x1b'), "piped help has escapes\n{help}");

        for (at, style) in ASCII_STYLES.iter().enumerate() {
            let entry = entry_at(&help, style);
            let sample = sample_at(&help, style, entry)
                .unwrap_or_else(|| panic!("`{command}`: no {style} sample\n{help}"));
            if let Some(next) = ASCII_STYLES.get(at + 1) {
                assert!(sample < entry_at(&help, next), "`{command}`: {style}");
            }
        }
    }
}

#[test]
fn help_narrower_than_the_samples_leaves_them_out() {
    for (columns, shown) in [(SAMPLE_HELP_WIDTH - 1, false), (SAMPLE_HELP_WIDTH, true)] {
        let env = Env::new();
        let mut command = env.command(&["encode", "--help"]);
        command.env("NO_COLOR", "1");
        let run = in_terminal_sized(command, columns, 40);
        assert!(run.status.success(), "{run:?}");

        for style in ASCII_STYLES {
            assert_eq!(
                sample_at(&run.stdout, style, 0).is_some(),
                shown,
                "{style} at {columns} columns\n{}",
                run.stdout
            );
        }
    }
}

#[test]
fn coloured_help_shows_the_samples_in_colour() {
    let env = Env::new();
    let mut command = env.command(&["encode", "--help"]);
    command.env("TERM", "xterm-256color");
    let run = in_terminal_sized(command, 100, 40);
    assert!(run.status.success(), "{run:?}");

    for style in ASCII_STYLES {
        let sample = fs::read_to_string(sample_path(style)).unwrap();
        for line in sample.lines() {
            assert!(
                run.stdout.contains(&format!("{SAMPLE_INDENT}{line}")),
                "{style}: {line:?}"
            );
        }
    }
}

#[test]
fn help_samples_are_the_renderer_s_art() {
    let env = Env::new();
    for style in ASCII_STYLES {
        let art = env.home().join(format!("{style}.ansi"));
        let output = env.senna(&[
            "encode",
            "test_fixtures/help-sample.png",
            "-o",
            art.to_str().unwrap(),
            "-m",
            "ascii",
            "--ascii-style",
            style,
            "-w",
            "80",
        ]);
        assert!(output.status.success(), "{output:?}");

        assert!(
            fs::read_to_string(&art).unwrap() == fs::read_to_string(sample_path(style)).unwrap(),
            "src/help_samples/{style}.ansi is stale: run sh test_fixtures/make_help_samples.sh"
        );
    }
}
