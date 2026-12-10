# Senna

This project is a tribute to Ayrton Senna, the greatest Formula 1 driver of all time in my eyes and
my biggest idol, as he is for so many Brazilians.

Ayrton Senna was born in São Paulo in 1960. He won three world championships with McLaren, in 1988,
1990 and 1991, with 41 Grand Prix wins and 65 pole positions, and he won the Monaco Grand Prix six
times. He raced with the colours of Brazil on his helmet and often celebrated with the flag in his
hand. He died at Imola on 1 May 1994, aged 34. His legacy goes beyond the track: the Instituto
Ayrton Senna, founded that same year by his sister Viviane, works for public education and has
reached students in more than 3,000 Brazilian municipalities, and in 2023 Brazil named him patron of
Brazilian sport.

With Senna on the screen every time a terminal opens, he stays present in my memory and in the
memory of every fan who happens to use this project, and even more in the memory of those who
choose a banner with Ayrton Senna on it.

Obrigado, Ayrton.

Turn any image into 24-bit colour ANSI art and show it, next to your system info, every time a
shell starts.

![senna banner in a 120-column terminal](docs/images/banner-120.png)

The art above is `senna banner` as it runs in my own terminal: an image turned into coloured ASCII
(`ascii` mode, `tinted` style) beside a text panel with the user and host, OS, chip, memory and disk
meters, uptime, date and time, and a row of dots, one for each colour of the art.

The banner fits the pane it is printed in. In a narrower pane, such as a split, senna picks a
smaller art and re-lays the text panel to match:

![senna banner in a 60-column pane](docs/images/banner-60.png)

The icons come from a [Nerd Font](https://www.nerdfonts.com/); turn them off with
`icons = false` if your terminal font has none.

## Install

With [Homebrew](https://brew.sh), on macOS and Linux:

```sh
brew install jeffujioka/tap/senna
```

On Debian or Ubuntu (amd64 or arm64), download `senna_<version>_<arch>.deb` from the
[releases page](https://github.com/jeffujioka/senna/releases), then:

```sh
sudo apt install ./senna_<version>_<arch>.deb
```

Each [release](https://github.com/jeffujioka/senna/releases) also ships a
`senna-<tag>-<target>.tar.gz` archive, with a `.sha256` checksum beside it, for
`aarch64-apple-darwin`, `x86_64-apple-darwin`, `x86_64-unknown-linux-gnu` and
`aarch64-unknown-linux-gnu`. Download the one for your machine and its `.sha256` into one
folder. Then, in the folder that holds both files, check the archive, unpack it and move
`senna` onto your `PATH`:

```sh
shasum -a 256 -c senna-<tag>-<target>.tar.gz.sha256
tar -xzf senna-<tag>-<target>.tar.gz
mkdir -p ~/.local/bin
mv senna ~/.local/bin/
```

To also check the archive's build attestation:

```sh
gh attestation verify senna-<tag>-<target>.tar.gz --repo jeffujioka/senna
```

On macOS, a tarball downloaded in a browser is quarantined, and macOS refuses to run `senna`
until you clear the flag:

```sh
xattr -d com.apple.quarantine ~/.local/bin/senna
```

From source, with Rust 1.87 or newer:

```sh
cargo install --git https://github.com/jeffujioka/senna
```

or from a clone:

```sh
git clone https://github.com/jeffujioka/senna
cd senna
cargo install --path .
```

## Quick start

```sh
senna init path/to/image.png   # write the config, the art and the system info cache
senna banner                   # show it
```

`senna init` accepts PNG, JPEG, WebP, BMP, GIF (first frame) and TIFF files. Add `-i` to be asked
about the render mode, the ascii style, the width and which system details to show, `--minimal` to
start from a short config, and `-f` to overwrite an existing setup.

To show the banner at the start of every interactive shell, add this to `~/.zshrc` or `~/.bashrc`:

```sh
command -v senna &>/dev/null && senna banner
```

`senna banner` prints nothing when its output is not a terminal, so scripts and pipes are not
affected.

## Commands

- `senna init [IMAGE]`: set senna up from an image.
- `senna encode [IMAGE]`: encode an image into an art file, to try settings without touching your
  banner (`-o <file>`).
- `senna banner [ART]`: show the art and the text panel, sized for the pane.
- `senna cache`: refresh the system info cache (`senna banner --refresh-cache` does the same
  before showing the banner).

Run `senna <command> --help` for every option.

## Render modes

`-m, --mode` on `init` and `encode`, or `mode` under `[encode]` in the config:

- `ascii`: one pixel per character, picked by brightness. `--ascii-style` is one of `plain`,
  `bright`, `dense` or `tinted`.
- `halfblock`: two pixels per cell, stacked.
- `quadrant`: 2×2 pixels per cell.
- `braille`: 2×4 pixels per cell.

## Configuration

Everything lives in `$XDG_CONFIG_HOME/senna`, or `~/.config/senna` when that is not set:

- `config.toml`: your settings. Every key is optional and commented in the file `senna init` writes.
- `art.ansi`: the encoded art.
- `image.png`: a copy of your image, which the banner resizes to fit each pane.
- `cache`: the system details that rarely change (host, OS, processor), looked up once.
- `sizes/`: the sized art of the 16 most recently used pane sizes.

The text panel is a list of blocks in `[[banner.text.blocks]]`. A block takes a `label`, an `icon`
and either `content`, with variables such as `{hostname}`, `{os}`, `{cpu}`, `{gpu}`, `{ram_meter}`,
`{disk_meter}`, `{uptime}`, `{date}` and `{time}` and `{cmd:...}` for the output of a command, or a
`command` run through `sh -c` with a 3-second limit:

```toml
[[banner.text.blocks]]
label = "day"
command = "date '+%A, %d %B'"
color = "#87AFFF"
```

## License

[MIT](LICENSE)
