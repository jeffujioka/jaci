//! The help output of `jaci`: how it wraps at the terminal width.

mod common;

use common::{Env, in_terminal_sized, one_line, stdout};

/// The longest line of `text`, in characters.
fn longest_line(text: &str) -> usize {
    text.lines().map(|line| line.chars().count()).max().unwrap()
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
