//! The help output of `jaci`: how it wraps at the terminal width.

mod common;

use common::{Env, in_terminal_sized, one_line, stdout};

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

/// `jaci encode --help` on a terminal `columns` wide with `NO_COLOR` set.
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
    let output = Env::new().jaci(&["encode", "--help"]);
    assert!(output.status.success());
    let help = stdout(&output);

    assert!(longest_line(&help) <= 100, "{help}");
    let text = one_line(&help);
    for description in [
        "The art file to write [default: [banner].image, else <config folder>/art.ansi]",
        "The render mode [default: [encode].mode, else ascii] [possible values: ascii, halfblock, quadrant, braille]",
        "How ascii mode picks and colours its characters [default: [encode].ascii_style, else bright] [possible values: plain, bright, dense, tinted]",
        "The ascii mode characters, darkest first [default: [encode].charset, else the ascii style's own]",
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
    let output = Env::new().jaci(&["--help"]);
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
        ("init", "Set jaci up from an image"),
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
    let output = Env::new().jaci(&["banner", "--help"]);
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
    let output = Env::new().jaci(&["--help"]);
    assert!(output.status.success());
    let help = stdout(&output);

    let last = help.lines().rev().find(|line| !line.trim().is_empty());
    assert_eq!(
        last,
        Some("Run 'jaci COMMAND --help' for more information on a command."),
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
