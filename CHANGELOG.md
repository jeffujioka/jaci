# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.1.1](https://github.com/jeffujioka/senna/releases/tag/v0.1.1) - 2026-12-10

### Added

- *(release)* build aarch64-unknown-linux-gnu on an arm runner
- *(cli)* show a sample of each ascii style in the help
- *(cli)* explain every option and argument of init and banner in plain words
- *(cli)* explain every option and argument of encode in plain words
- *(cli)* print the same help page for -h and --help
- *(cli)* give each render mode and ascii style its own help entry
- *(cli)* colour the help output with Docker's scheme
- *(cli)* close the root help with a footer
- *(cli)* show one-line command summaries in the help
- *(cli)* wrap help output at the terminal width
- *(init)* add -f/--force to skip the overwrite question
- *(init)* let the options answer the interactive questions
- *(init)* refuse the mode and style options with --minimal
- *(init)* take the mode and style options and refuse a mismatch
- *(banner)* show sized art laid out for the pane
- *(compose)* pick the banner layout and art width for the pane
- *(encode)* keep the saved image and drop the sized art
- *(config)* add the banner's size limits
- *(init)* write the panel look in the full config
- *(panel)* label rows, title and dots in the resolved panel
- *(sysinfo)* add user, meter, date, time and week variables
- *(palette)* read the art palette from an art file
- *(init)* ask for the ascii style in interactive init
- *(encode)* default to bright ascii and add --ascii-style
- *(size)* sharpen resampled opaque images in quadrant mode
- *(render)* add the quadrant render mode
- *(render)* add the bright, dense and tinted ascii styles
- *(release)* license jaci under MIT and ship LICENSE in archives
- *(init)* set jaci up with jaci init
- *(banner)* load config, resolve the text panel and show the banner
- *(image)* read, resize and render images as terminal art

### Fixed

- make the .deb packages depend on glibc 2.17
- *(text)* clean literals like command output and carry block colours
- keep Lanczos colour, refuse blank commands, clean command output
- harden sizing, init and release; share ansi and test helpers

### Other

- point the quarantine note at the installed senna
- check the archive before unpacking it in the README
- name the next release candidate with release-plz
- *(crate)* make the crate publish-ready and list every install way
- *(release)* push the Homebrew formula to the tap after publish
- *(release)* render the Homebrew formula from the release checksums
- *(release)* give the .deb a short plain description
- *(release)* ship a .deb for each Linux build
- *(release)* upload a checksum beside every archive and attest it
- *(release)* stop a release whose tag differs from the crate version
- check every push to main and every pull request
- *(readme)* say that the banner keeps Senna in memory
- *(readme)* add a tribute to Ayrton Senna and refresh the screenshots
- format the code after the rename
- add a README with screenshots of the banner
- [**breaking**] rename the project from jaci to senna
- *(help)* tighten the init and banner help wording
- *(cli)* make the colour test independent of CI and TERM
- *(cli)* remove COLUMNS from the env of the jaci runs
- add the ascii styles and quadrant design and plan
- *(banner)* decide the text panel once and carry it in a Panel
- *(release)* install with cargo and release three targets on v* tags
