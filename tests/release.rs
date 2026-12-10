//! Installation: `cargo install` gives a `senna` binary, and the release
//! workflow builds one archive per release target on a pushed `v*` tag.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use tempfile::TempDir;
use yaml_rust2::{Yaml, YamlLoader};

/// The targets a tagged release builds (D40).
const RELEASE_TARGETS: [&str; 4] = [
    "aarch64-apple-darwin",
    "aarch64-unknown-linux-gnu",
    "x86_64-apple-darwin",
    "x86_64-unknown-linux-gnu",
];
/// The release targets built against an old glibc rather than the runner's.
const LINUX_TARGETS: [&str; 2] = ["aarch64-unknown-linux-gnu", "x86_64-unknown-linux-gnu"];
/// The macOS runner label: GitHub's own alias, which never retires the way
/// `macos-14` did on 2 November 2026.
const MACOS_RUNNER: &str = "macos-latest";
/// The release's tag, as a workflow run step names it.
const TAG: &str = "\"$GITHUB_REF_NAME\"";

#[test]
#[ignore = "runs a full release build of senna through cargo install"]
fn cargo_install_gives_senna_binary() {
    let scratch = TempDir::new().unwrap();
    let root = scratch.path().join("root");
    let install = Command::new(env!("CARGO"))
        .args([
            "install",
            "--locked",
            "--path",
            env!("CARGO_MANIFEST_DIR"),
            "--root",
        ])
        .arg(&root)
        // Its own target folder, so it never waits on this test run's lock.
        .env("CARGO_TARGET_DIR", scratch.path().join("target"))
        .output()
        .unwrap();
    assert!(
        install.status.success(),
        "cargo install failed: {}",
        String::from_utf8_lossy(&install.stderr)
    );

    let version = Command::new(root.join("bin").join("senna"))
        .arg("--version")
        .output()
        .unwrap();

    assert!(version.status.success());
    assert_eq!(
        String::from_utf8(version.stdout).unwrap(),
        format!("senna {}\n", env!("CARGO_PKG_VERSION"))
    );
}

#[test]
fn ci_checks_every_push_and_pull_request() {
    let workflow = workflow("ci.yml");

    let trigger = &workflow["on"];
    assert_eq!(keys(trigger), ["push", "pull_request"]);
    assert_eq!(
        keys(&trigger["push"]),
        ["branches"],
        "a push of branches alone"
    );
    assert_eq!(strings(&trigger["push"]["branches"]), ["main"]);
    assert!(
        trigger["pull_request"].is_null(),
        "every pull request, whatever its branch"
    );

    let jobs = workflow["jobs"].as_hash().unwrap();
    assert_eq!(jobs.len(), 1, "one job checks every change");
    let check = jobs.values().next().unwrap();
    assert_eq!(check["runs-on"].as_str(), Some("${{ matrix.runner }}"));
    let runners = strings(&check["strategy"]["matrix"]["runner"]);
    assert_eq!(runners, ["ubuntu-latest", MACOS_RUNNER]);

    for runner in runners {
        let mut entry = yaml_rust2::yaml::Hash::new();
        entry.insert(Yaml::from_str("runner"), Yaml::from_str(runner));
        let entry = Yaml::Hash(entry);
        let configs = steps(check, &entry);
        let steps = commands(check, &entry);
        let step = |wanted: &str| {
            steps
                .iter()
                .position(|step| step == wanted)
                .unwrap_or_else(|| panic!("{runner}: {wanted} in {steps:#?}"))
        };

        let checkout = step("actions/checkout@v4");
        let toolchain = step("dtolnay/rust-toolchain@stable");
        assert_eq!(
            configs[toolchain]["with"]["components"].as_str(),
            Some("rustfmt, clippy"),
            "{runner}: the toolchain has rustfmt and clippy"
        );
        let formatted = step("cargo fmt --check");
        let linted = step("cargo clippy --all-targets --locked -- -D warnings");
        let tested = step("cargo test --locked");
        assert!(
            checkout < toolchain && toolchain < formatted.min(linted).min(tested),
            "{runner}: the checks run on the checked-out code with the toolchain"
        );
        // A failed check fails the job, so none of them may be let off.
        for checked in [formatted, linted, tested] {
            assert!(
                configs[checked]["continue-on-error"].is_badvalue(),
                "{runner}: {} fails the check",
                steps[checked]
            );
        }
    }
}

#[test]
fn tagged_release_builds_four_targets() {
    let workflow = workflow("release.yml");

    let trigger = &workflow["on"];
    assert_eq!(keys(trigger), ["push"], "the workflow runs on push alone");
    assert_eq!(keys(&trigger["push"]), ["tags"], "a push of tags alone");
    assert_eq!(strings(&trigger["push"]["tags"]), ["v*"]);

    let jobs = workflow["jobs"].as_hash().unwrap();
    let mut builds = jobs
        .iter()
        .filter(|(_, job)| !job["strategy"]["matrix"].is_badvalue());
    let (build_name, build) = builds.next().expect("a job with a build matrix");
    assert!(builds.next().is_none(), "one build matrix");

    let matrix = build["strategy"]["matrix"]["include"]
        .as_vec()
        .expect("a matrix of included targets");
    let mut targets: Vec<&str> = matrix
        .iter()
        .map(|entry| entry["target"].as_str().unwrap())
        .collect();
    targets.sort_unstable();
    assert_eq!(targets, RELEASE_TARGETS);

    // The token is in the env of the steps that run gh alone, and no
    // checkout leaves it in `.git/config`, so no build script, proc-macro or
    // test the build runs can read it. An action can still take it as a
    // default input of its own.
    assert!(workflow["env"].is_badvalue(), "no workflow-wide env");
    for (name, job) in jobs {
        assert!(job["env"].is_badvalue(), "{name:?}: no job-wide env");
        for step in job["steps"].as_vec().expect("steps") {
            let env = &step["env"];
            if step["uses"]
                .as_str()
                .is_some_and(|uses| uses.starts_with("actions/checkout@"))
            {
                assert_eq!(
                    step["with"]["persist-credentials"].as_bool(),
                    Some(false),
                    "{name:?}: the checkout keeps no token"
                );
            }
            let runs_gh = step["run"]
                .as_str()
                .is_some_and(|run| run.split_whitespace().any(|word| word == "gh"));
            if runs_gh {
                assert_eq!(
                    env["GH_TOKEN"].as_str(),
                    Some("${{ github.token }}"),
                    "{step:?}"
                );
                assert_eq!(
                    env["GH_REPO"].as_str(),
                    Some("${{ github.repository }}"),
                    "{step:?}"
                );
            } else {
                assert!(env["GH_TOKEN"].is_badvalue(), "{step:?}: no token");
            }
        }
    }

    // Drafted first, so no build failure leaves a public, partial release;
    // a re-run keeps the draft it made before.
    let create = &workflow["jobs"][build["needs"].as_str().expect("the build needs a job")];
    assert!(
        commands(create, &Yaml::Null).iter().any(|run| {
            run.starts_with(&format!(
                "gh release view {TAG} || gh release create {TAG} "
            )) && run.split_whitespace().any(|word| word == "--draft")
        }),
        "the builds upload to a draft release, created once"
    );
    assert!(
        jobs.values()
            .filter(|job| job["needs"] == *build_name)
            .any(|job| commands(job, &Yaml::Null)
                .contains(&format!("gh release edit {TAG} --draft=false"))),
        "a job after every build publishes the release"
    );

    // The archives hold the repo root's licence (below).
    assert!(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("LICENSE")
            .is_file(),
        "a LICENSE at the repo root"
    );

    for entry in matrix {
        let target = entry["target"].as_str().unwrap();
        let configs = steps(build, entry);
        let steps = commands(build, entry);
        let step = |wanted: &dyn Fn(&str) -> bool, what: &str| {
            steps
                .iter()
                .position(|step| wanted(step))
                .unwrap_or_else(|| panic!("{target}: {what} in {steps:#?}"))
        };

        if target == "aarch64-unknown-linux-gnu" {
            assert_eq!(
                entry["runner"].as_str(),
                Some("ubuntu-24.04-arm"),
                "{target}: built natively on an arm runner"
            );
            assert_eq!(
                entry["native"].as_bool(),
                Some(true),
                "{target}: the arm runner matches the target, so it is tested"
            );
        }
        if target.ends_with("-apple-darwin") {
            assert_eq!(
                entry["runner"].as_str(),
                Some(MACOS_RUNNER),
                "{target}: built on a macOS runner label that GitHub still serves"
            );
        }
        let built = if LINUX_TARGETS.contains(&target) {
            // glibc 2.17, the oldest Rust supports, not the runner's own.
            let zig = step(&|step| step.starts_with("mlugg/setup-zig@"), "zig");
            let zig_version = configs[zig]["with"]["version"].as_str().unwrap_or_default();
            assert!(
                exact_version(zig_version),
                "zig pinned, not {zig_version:?}"
            );
            let zigbuild = step(
                &|step| {
                    step.strip_prefix("cargo install --locked cargo-zigbuild --version ")
                        .is_some_and(exact_version)
                },
                "cargo-zigbuild at a pinned version",
            );
            let built = step(
                &|step| step == format!("cargo zigbuild --release --locked --target {target}.2.17"),
                "a release build against glibc 2.17",
            );
            let checked = step(
                &|step| {
                    step.contains("objdump -T") && step.contains("GLIBC_") && step.contains("2.17")
                },
                "a check of the binary's glibc symbol versions",
            );
            // bash runs with pipefail, so a failed objdump fails the step.
            assert_eq!(
                configs[checked]["shell"].as_str(),
                Some("bash"),
                "the check's shell"
            );
            assert!(
                steps[checked].contains("test -n \"$versions\""),
                "the check fails when objdump finds no glibc version"
            );
            assert!(
                zig < built && zigbuild < built && built < checked,
                "{target}: zig and cargo-zigbuild, then the build, then the check"
            );
            checked
        } else {
            step(
                &|step| step == format!("cargo build --release --locked --target {target}"),
                "a release build from the lock file",
            )
        };
        if entry["native"].as_bool().unwrap() {
            let tested = step(&|step| step == "cargo test --locked", "the tests");
            assert!(tested < built, "{target}: tested before it is built");
        }

        // The binary and, beside it, the licence it is released under.
        let archive = format!("senna-${{{{ github.ref_name }}}}-{target}.tar.gz");
        let packaged = step(
            &|step| {
                step == format!(
                    "tar -czf {archive} -C target/{target}/release senna \
                     -C \"$GITHUB_WORKSPACE\" LICENSE"
                )
            },
            "the archive of the binary and LICENSE",
        );
        let uploaded = step(
            &|step| {
                step.starts_with(&format!("gh release upload {TAG} "))
                    && step.contains(&format!(" {archive}"))
                    && step.split_whitespace().any(|word| word == "--clobber")
            },
            "an upload of the archive that a re-run may repeat",
        );
        assert!(
            built < packaged && packaged < uploaded,
            "{target}: step order"
        );
    }
}

#[test]
fn every_archive_has_a_checksum_and_attestation() {
    let workflow = workflow("release.yml");

    // Attesting needs an OIDC token and leave to write attestations; the
    // uploads still need the release's contents.
    let permissions = &workflow["permissions"];
    for (permission, access) in [
        ("contents", "write"),
        ("id-token", "write"),
        ("attestations", "write"),
    ] {
        assert_eq!(
            permissions[permission].as_str(),
            Some(access),
            "the workflow's {permission} permission"
        );
    }

    let build = build_job(&workflow);
    for entry in build["strategy"]["matrix"]["include"].as_vec().unwrap() {
        let target = entry["target"].as_str().unwrap();
        let configs = steps(build, entry);
        let steps = commands(build, entry);
        let step = |wanted: &dyn Fn(&str) -> bool, what: &str| {
            steps
                .iter()
                .position(|step| wanted(step))
                .unwrap_or_else(|| panic!("{target}: {what} in {steps:#?}"))
        };

        let archive = format!("senna-${{{{ github.ref_name }}}}-{target}.tar.gz");
        let packaged = step(
            &|step| step.starts_with(&format!("tar -czf {archive} ")),
            "the archive",
        );
        // `<hex>  <archive>`, the archive named as uploaded, not by a path.
        let summed = step(
            &|step| step == format!("shasum -a 256 {archive} > {archive}.sha256"),
            "the archive's checksum",
        );
        let attested = step(
            &|step| {
                step.strip_prefix("actions/attest-build-provenance@v")
                    .is_some_and(|major| {
                        !major.is_empty() && major.bytes().all(|byte| byte.is_ascii_digit())
                    })
            },
            "a build-provenance attestation pinned to a major version",
        );
        // `commands` fills in the matrix in `uses` and `run` alone.
        assert_eq!(
            configs[attested]["with"]["subject-path"]
                .as_str()
                .map(|path| path.replace("${{ matrix.target }}", target)),
            Some(archive.clone()),
            "{target}: the archive is attested"
        );
        let uploaded = step(
            &|step| {
                // `${{ github.ref_name }}` holds spaces, so the names are
                // matched with the spaces around them, not as words.
                step.starts_with(&format!("gh release upload {TAG} "))
                    && step.contains(&format!(" {archive} "))
                    && step.contains(&format!(" {archive}.sha256 "))
                    && step.split_whitespace().any(|word| word == "--clobber")
            },
            "an upload of the archive beside its checksum",
        );
        assert!(
            packaged < summed && summed < uploaded && packaged < attested,
            "{target}: the archive is packed before it is summed, attested and uploaded"
        );
    }
}

#[test]
fn tag_must_match_crate_version() {
    let workflow = workflow("release.yml");
    let build = build_job(&workflow);
    let draft = &workflow["jobs"][build["needs"].as_str().expect("the build needs a job")];
    let configs = steps(draft, &Yaml::Null);
    let steps = commands(draft, &Yaml::Null);
    let step = |wanted: &dyn Fn(&str) -> bool, what: &str| {
        steps
            .iter()
            .position(|step| wanted(step))
            .unwrap_or_else(|| panic!("{what} in {steps:#?}"))
    };
    let checkout = step(
        &|step| step.starts_with("actions/checkout@"),
        "a checkout of Cargo.toml",
    );
    let checked = configs
        .iter()
        .position(|config| {
            config["name"].as_str() == Some("Check the tag is v<Cargo.toml's version>")
        })
        .unwrap_or_else(|| panic!("the tag check in {steps:#?}"));
    let drafted = step(
        &|step| step.contains("gh release create "),
        "the draft release",
    );
    assert!(
        checkout < checked && checked < drafted,
        "the tag is checked against the checked-out Cargo.toml before the draft"
    );

    // The check itself, run against a crate at 0.1.0 whose dependencies
    // carry other versions, with the repository's scripts beside it.
    let crate_dir = TempDir::new().unwrap();
    fs::write(
        crate_dir.path().join("Cargo.toml"),
        "[package]\n\
         name = \"crate\"\n\
         version = \"0.1.0\"\n\
         \n\
         [dependencies]\n\
         one = { version = \"0.2.0\" }\n\
         \n\
         [dependencies.two]\n\
         version = \"0.2.0\"\n",
    )
    .unwrap();
    std::os::unix::fs::symlink(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("scripts"),
        crate_dir.path().join("scripts"),
    )
    .unwrap();
    let check = |tag: &str| {
        run_step(
            &steps[checked],
            crate_dir.path(),
            &[("GITHUB_REF_NAME", tag)],
        )
        .status
        .success()
    };
    assert!(!check("v0.2.0"), "v0.2.0 stops a release of 0.1.0");
    assert!(check("v0.1.0"), "v0.1.0 releases 0.1.0");
}

#[test]
fn crate_version_reads_and_sets_only_the_package_version() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let script = root.join("scripts/crate-version.sh");
    let dir = TempDir::new().unwrap();
    for file in ["Cargo.toml", "Cargo.lock"] {
        fs::copy(root.join(file), dir.path().join(file)).unwrap();
    }
    let run = |args: &[&str]| {
        let output = Command::new(&script)
            .args(args)
            .current_dir(dir.path())
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "crate-version.sh {args:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap()
    };

    // The crate's own version: an RC build runs these tests at its RC version.
    assert_eq!(run(&[]), format!("{}\n", env!("CARGO_PKG_VERSION")));

    // A version no release reaches, so it differs from any version built.
    assert_eq!(run(&["9.9.9-test.1"]), "");
    assert_eq!(
        senna_versions(dir.path()),
        ("9.9.9-test.1".to_owned(), "9.9.9-test.1".to_owned())
    );
    for file in ["Cargo.toml", "Cargo.lock"] {
        let before = fs::read_to_string(root.join(file)).unwrap();
        let after = fs::read_to_string(dir.path().join(file)).unwrap();
        assert_eq!(
            before.lines().count(),
            after.lines().count(),
            "{file}: no line added or removed"
        );
        let changed = before
            .lines()
            .zip(after.lines())
            .filter(|(before, after)| before != after)
            .count();
        assert_eq!(changed, 1, "{file}: one line changed");
    }
    assert_eq!(run(&[]), "9.9.9-test.1\n");
}

/// A `fix:`, a `docs:`, a `feat:` and a breaking change, in that order, as
/// pushed to `main` after the stable release v0.1.1.
const SERIES: [(&str, &str); 4] = [
    ("src/main.rs", "fix: keep the banner width"),
    ("README.md", "docs: say how to install"),
    ("src/main.rs", "feat: add a flag"),
    ("src/main.rs", "feat!: drop the old flag"),
];

/// The RC tag after the first `pushes` of [`SERIES`] on v0.1.1, each push
/// but the last tagged with its RC, v0.1.2-rc.1 onwards.
fn rc_after_series(pushes: usize) -> String {
    let repo = CrateRepo::new("0.1.1");
    repo.tag("v0.1.1");
    let released = repo.released("v0.1.1");
    for (index, (file, message)) in SERIES[..pushes].iter().enumerate() {
        if index > 0 {
            repo.tag(&format!("v0.1.2-rc.{index}"));
        }
        repo.change(file, message);
    }
    repo.rc_tag(Some(&released))
}

#[test]
#[ignore = "runs release-plz"]
fn fix_after_stable_release_starts_rc_series() {
    assert_eq!(rc_after_series(1), "v0.1.2-rc.1");
}

#[test]
#[ignore = "runs release-plz"]
fn docs_change_takes_next_rc_number() {
    assert_eq!(rc_after_series(2), "v0.1.2-rc.2");
}

#[test]
#[ignore = "runs release-plz"]
fn feature_in_0x_keeps_patch_bump() {
    assert_eq!(rc_after_series(3), "v0.1.2-rc.3");
}

#[test]
#[ignore = "runs release-plz"]
fn breaking_change_restarts_series_at_new_minor() {
    assert_eq!(rc_after_series(4), "v0.2.0-rc.1");
}

#[test]
#[ignore = "runs release-plz"]
fn change_outside_package_publishes_no_rc() {
    let repo = CrateRepo::new("0.2.0");
    repo.tag("v0.2.0");
    let released = repo.released("v0.2.0");
    repo.change(".github/workflows/ci.yml", "ci: cache the toolchain");
    assert_eq!(repo.rc_tag(Some(&released)), "");
}

#[test]
#[ignore = "runs release-plz against crates.io"]
fn merging_this_work_proposes_0_1_1() {
    let repo = CrateRepo::new("0.1.0");
    repo.tag("v0.1.0");
    let set = run_step("scripts/crate-version.sh 0.1.1", repo.path(), &[]);
    assert!(set.status.success(), "{set:?}");
    repo.git(&["commit", "-q", "-am", "feat: release automation"]);

    assert_eq!(repo.rc_tag(None), "v0.1.1-rc.1");
    let changelog = fs::read_to_string(repo.path().join("CHANGELOG.md")).unwrap();
    assert!(
        changelog.lines().any(|line| line.starts_with("## [0.1.1]")),
        "the release PR's section: {changelog}"
    );

    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    assert_eq!(
        senna_versions(root),
        ("0.1.1".to_owned(), "0.1.1".to_owned())
    );
    let config: toml::Table = fs::read_to_string(root.join("release-plz.toml"))
        .unwrap()
        .parse()
        .unwrap();
    let workspace = &config["workspace"];
    assert_eq!(workspace["release_always"].as_bool(), Some(false));
    assert_eq!(workspace["git_release_draft"].as_bool(), Some(true));
    assert_eq!(workspace["git_release_type"].as_str(), Some("auto"));
    assert_ne!(
        workspace
            .get("features_always_increment_minor")
            .and_then(toml::Value::as_bool),
        Some(true),
        "a feature in 0.x raises the patch"
    );
}

#[test]
fn rerun_rebuilds_the_same_rc() {
    let repo = CrateRepo::new("0.1.1");
    repo.tag("v0.1.1");
    repo.change("src/main.rs", "fix: keep the banner width");
    repo.tag("v0.1.2-rc.1");
    repo.change("README.md", "docs: say how to install");
    repo.tag("v0.1.2-rc.2");

    // No release-plz on this PATH: the tag at HEAD alone names the RC.
    let rerun = run_step(
        "scripts/rc-tag.sh",
        repo.path(),
        &[
            ("PATH", "/usr/bin:/bin"),
            ("GIT_CONFIG_GLOBAL", "/dev/null"),
        ],
    );
    assert!(
        rerun.status.success(),
        "rc-tag.sh failed: {}",
        String::from_utf8_lossy(&rerun.stderr)
    );
    assert_eq!(String::from_utf8(rerun.stdout).unwrap(), "v0.1.2-rc.2\n");
    assert_eq!(
        repo.git(&["tag", "--list", "v0.1.2-rc.*"]),
        "v0.1.2-rc.1\nv0.1.2-rc.2\n"
    );
}

#[test]
#[ignore = "runs release-plz"]
fn failing_release_plz_names_no_tag() {
    let repo = CrateRepo::new("0.1.1");
    repo.tag("v0.1.1");
    repo.change("src/main.rs", "fix: keep the banner width");
    let missing = TempDir::new().unwrap();
    let output = Command::new(repo.path().join("scripts/rc-tag.sh"))
        .arg("--registry-manifest-path")
        .arg(missing.path().join("missing/Cargo.toml"))
        .current_dir(repo.path())
        .envs(GIT_ENV)
        .output()
        .unwrap();
    assert!(!output.status.success(), "release-plz's failure fails it");
    assert_eq!(String::from_utf8(output.stdout).unwrap(), "", "no tag");
}

/// `script` run as a workflow's `run` step: bash with pipefail, in `dir`,
/// with `env` added to the test's environment.
fn run_step(script: &str, dir: &Path, env: &[(&str, &str)]) -> Output {
    Command::new("bash")
        .args(["-eo", "pipefail", "-c", script])
        .current_dir(dir)
        .envs(env.iter().copied())
        .output()
        .unwrap()
}

/// senna's version in `dir`'s `Cargo.toml` and in its `Cargo.lock`.
fn senna_versions(dir: &Path) -> (String, String) {
    let read = |file: &str| -> toml::Table {
        fs::read_to_string(dir.join(file)).unwrap().parse().unwrap()
    };
    let manifest = read("Cargo.toml");
    let lock = read("Cargo.lock");
    let locked = lock["package"]
        .as_array()
        .unwrap()
        .iter()
        .find(|package| package["name"].as_str() == Some("senna"))
        .expect("senna in Cargo.lock");
    (
        manifest["package"]["version"].as_str().unwrap().to_owned(),
        locked["version"].as_str().unwrap().to_owned(),
    )
}

/// git's environment in a [`CrateRepo`]: no developer config, a fixed author.
const GIT_ENV: [(&str, &str); 6] = [
    ("GIT_CONFIG_GLOBAL", "/dev/null"),
    ("GIT_CONFIG_NOSYSTEM", "1"),
    ("GIT_AUTHOR_NAME", "senna"),
    ("GIT_AUTHOR_EMAIL", "senna@example.com"),
    ("GIT_COMMITTER_NAME", "senna"),
    ("GIT_COMMITTER_EMAIL", "senna@example.com"),
];

/// A temporary git repository of senna's crate on `main`, for release-plz.
struct CrateRepo {
    repo: TempDir,
    /// The checkouts of released tags, outside the repository.
    worktrees: TempDir,
}

impl CrateRepo {
    /// The crate's files at `version`, committed as `chore: senna <version>`.
    fn new(version: &str) -> CrateRepo {
        let repo = CrateRepo {
            repo: TempDir::new().unwrap(),
            worktrees: TempDir::new().unwrap(),
        };
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        for entry in [
            "src",
            "Cargo.toml",
            "Cargo.lock",
            "README.md",
            "LICENSE",
            ".gitignore",
            "release-plz.toml",
            "scripts",
        ] {
            copy_tree(&root.join(entry), &repo.path().join(entry));
        }
        repo.git(&["init", "-q", "-b", "main"]);
        let set = run_step(
            &format!("scripts/crate-version.sh {version}"),
            repo.path(),
            &[],
        );
        assert!(set.status.success(), "{set:?}");
        repo.git(&["add", "-A"]);
        repo.git(&["commit", "-q", "-m", &format!("chore: senna {version}")]);
        repo
    }

    fn path(&self) -> &Path {
        self.repo.path()
    }

    /// git's stdout for `args`, which must succeed.
    fn git(&self, args: &[&str]) -> String {
        let output = Command::new("git")
            .args(args)
            .current_dir(self.path())
            .envs(GIT_ENV)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap()
    }

    /// A line `message` added to `file`, a comment in a `.rs` file, and
    /// committed with `message`.
    fn change(&self, file: &str, message: &str) {
        let path = self.path().join(file);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let line = if file.ends_with(".rs") {
            format!("// {message}\n")
        } else {
            format!("{message}\n")
        };
        fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .unwrap()
            .write_all(line.as_bytes())
            .unwrap();
        self.git(&["add", "--", file]);
        self.git(&["commit", "-q", "-m", message]);
    }

    fn tag(&self, name: &str) {
        self.git(&["tag", name]);
    }

    /// The `Cargo.toml` of a checkout of `tag`, the version as released.
    fn released(&self, tag: &str) -> PathBuf {
        let checkout = self.worktrees.path().join(tag);
        self.git(&[
            "worktree",
            "add",
            "-q",
            "--detach",
            checkout.to_str().unwrap(),
            tag,
        ]);
        checkout.join("Cargo.toml")
    }

    /// What `scripts/rc-tag.sh` names, compared with the `released` crate
    /// when given, else with crates.io.
    fn rc_tag(&self, released: Option<&Path>) -> String {
        let mut command = Command::new(self.path().join("scripts/rc-tag.sh"));
        if let Some(released) = released {
            command.arg("--registry-manifest-path").arg(released);
        }
        let output = command
            .current_dir(self.path())
            .envs(GIT_ENV)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "rc-tag.sh failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    }
}

/// `from`, a file or a folder and everything in it, copied to `to`.
fn copy_tree(from: &Path, to: &Path) {
    if from.is_dir() {
        fs::create_dir_all(to).unwrap();
        for entry in fs::read_dir(from).unwrap() {
            let entry = entry.unwrap();
            copy_tree(&entry.path(), &to.join(entry.file_name()));
        }
    } else {
        fs::copy(from, to).unwrap();
    }
}

#[test]
fn linux_builds_ship_deb_packages() {
    let workflow = workflow("release.yml");
    let build = build_job(&workflow);
    for entry in build["strategy"]["matrix"]["include"].as_vec().unwrap() {
        let target = entry["target"].as_str().unwrap();
        let configs = steps(build, entry);
        let steps = commands(build, entry);
        if !LINUX_TARGETS.contains(&target) {
            assert!(
                !steps.iter().any(|step| step.contains("cargo deb")
                    || step.contains("cargo-deb")
                    || step.contains("DEB")),
                "{target}: no .deb in {steps:#?}"
            );
            continue;
        }
        let step = |wanted: &dyn Fn(&str) -> bool, what: &str| {
            steps
                .iter()
                .position(|step| wanted(step))
                .unwrap_or_else(|| panic!("{target}: {what} in {steps:#?}"))
        };

        let checked = step(
            &|step| step.contains("objdump -T"),
            "the check of the glibc 2.17 binary",
        );
        let installed = step(
            &|step| {
                step.strip_prefix("cargo install --locked cargo-deb --version ")
                    .is_some_and(exact_version)
            },
            "cargo-deb at a pinned version",
        );
        // The name, run as on a v0.1.0 tag: the tag without its v.
        let named = step(
            &|step| step.contains("$GITHUB_ENV") && step.contains("DEB="),
            "the .deb's name",
        );
        let scratch = TempDir::new().unwrap();
        let env_file = scratch.path().join("env");
        let named_ok = Command::new("bash")
            .args(["-eo", "pipefail", "-c", &steps[named]])
            .env("GITHUB_REF_NAME", "v0.1.0")
            .env("GITHUB_ENV", &env_file)
            .status()
            .unwrap()
            .success();
        assert!(named_ok, "{target}: the naming step runs");
        let arch = if target.starts_with("x86_64-") {
            "amd64"
        } else {
            "arm64"
        };
        assert_eq!(
            fs::read_to_string(&env_file).unwrap(),
            format!("DEB=senna_0.1.0_{arch}.deb\n"),
            "{target}: senna_<version>_{arch}.deb"
        );
        // From the checked binary, not a build of its own.
        let packed = step(
            &|step| {
                step == format!("cargo deb --no-build --locked --target {target} --output \"$DEB\"")
            },
            "the .deb of the built binary",
        );
        let summed = step(
            &|step| step == "shasum -a 256 \"$DEB\" > \"$DEB.sha256\"",
            "the .deb's checksum",
        );
        let attested = configs
            .iter()
            .position(|config| {
                config["uses"]
                    .as_str()
                    .is_some_and(|uses| uses.starts_with("actions/attest-build-provenance@v"))
                    && config["with"]["subject-path"].as_str() == Some("${{ env.DEB }}")
            })
            .unwrap_or_else(|| panic!("{target}: the .deb's attestation in {steps:#?}"));
        let uploaded = step(
            &|step| {
                step.starts_with(&format!("gh release upload {TAG} "))
                    && step.contains(" \"$DEB\" ")
                    && step.contains(" \"$DEB.sha256\" ")
                    && step.split_whitespace().any(|word| word == "--clobber")
            },
            "an upload of the .deb beside its checksum",
        );
        assert!(
            checked < packed
                && installed < packed
                && named < packed
                && packed < summed
                && summed < uploaded
                && packed < attested,
            "{target}: the checked binary is packed, then summed, attested and uploaded"
        );
    }

    // The package: the binary in /usr/bin, its licence and readme in its
    // doc folder, and no Debian revision after the crate's version.
    let manifest: toml::Table =
        fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml"))
            .unwrap()
            .parse()
            .unwrap();
    let deb = &manifest["package"]["metadata"]["deb"];
    assert!(
        deb["maintainer"]
            .as_str()
            .is_some_and(|name| !name.is_empty()),
        "a maintainer"
    );
    assert_eq!(deb["revision"].as_str(), Some(""), "no Debian revision");
    // Plain text for `apt show`, not the README's markdown.
    assert!(
        deb["extended-description"]
            .as_str()
            .is_some_and(|text| !text.is_empty() && !text.contains(['#', '[', '`'])),
        "a plain extended description"
    );
    assert_eq!(deb["section"].as_str(), Some("utils"));
    assert_eq!(deb["priority"].as_str(), Some("optional"));
    let assets: Vec<Vec<&str>> = deb["assets"]
        .as_array()
        .unwrap()
        .iter()
        .map(|asset| {
            asset
                .as_array()
                .unwrap()
                .iter()
                .map(|part| part.as_str().unwrap())
                .collect()
        })
        .collect();
    assert_eq!(
        assets,
        [
            ["target/release/senna", "usr/bin/", "755"],
            ["LICENSE", "usr/share/doc/senna/", "644"],
            ["README.md", "usr/share/doc/senna/", "644"],
        ]
    );
}

#[test]
fn formula_names_each_archive_with_its_checksum() {
    let sums = TempDir::new().unwrap();
    let checksum = |index: usize| format!("{index}").repeat(64);
    for (index, target) in RELEASE_TARGETS.iter().enumerate() {
        let archive = format!("senna-v1.2.3-{target}.tar.gz");
        fs::write(
            sums.path().join(format!("{archive}.sha256")),
            format!("{}  {archive}\n", checksum(index)),
        )
        .unwrap();
    }
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("scripts/homebrew-formula.sh");
    let render = || {
        Command::new(&script)
            .arg("v1.2.3")
            .arg(sums.path())
            .output()
            .unwrap()
    };

    let rendered = render();
    assert!(
        rendered.status.success(),
        "the script failed: {}",
        String::from_utf8_lossy(&rendered.stderr)
    );
    let formula = String::from_utf8(rendered.stdout).unwrap();
    let lines: Vec<&str> = formula.lines().map(str::trim).collect();
    assert!(lines.contains(&"version \"1.2.3\""), "{formula}");
    for (index, target) in RELEASE_TARGETS.iter().enumerate() {
        let url = format!(
            "url \"https://github.com/jeffujioka/senna/releases/download/v1.2.3/senna-v1.2.3-{target}.tar.gz\""
        );
        let at = lines
            .iter()
            .position(|line| *line == url)
            .unwrap_or_else(|| panic!("{target}: its archive's URL in {formula}"));
        assert_eq!(
            lines.get(at + 1).copied(),
            Some(format!("sha256 \"{}\"", checksum(index)).as_str()),
            "{target}: its checksum after its URL"
        );
    }
    assert!(lines.contains(&"bin.install \"senna\""), "{formula}");
    assert!(
        lines.contains(&"assert_match version.to_s, shell_output(\"#{bin}/senna --version\")"),
        "{formula}"
    );

    // A missing checksum stops the formula.
    fs::remove_file(
        sums.path()
            .join("senna-v1.2.3-x86_64-apple-darwin.tar.gz.sha256"),
    )
    .unwrap();
    let missing = render();
    assert!(!missing.status.success(), "a missing checksum fails");
    assert!(!missing.stderr.is_empty(), "with a message");
}

#[test]
fn published_release_updates_the_tap() {
    let workflow = workflow("release.yml");
    let (job_name, homebrew) = tap_job(&workflow);
    let configs = steps(homebrew, &tap_token_set(true));
    let steps = commands(homebrew, &tap_token_set(true));
    let step = |wanted: &dyn Fn(&Yaml, &str) -> bool, what: &str| {
        configs
            .iter()
            .zip(&steps)
            .position(|(config, step)| wanted(config, step))
            .unwrap_or_else(|| panic!("{what} in {steps:#?}"))
    };
    let checkout_of = |config: &Yaml, step: &str, repository: Option<&str>| {
        step.starts_with("actions/checkout@") && config["with"]["repository"].as_str() == repository
    };

    // The release's archive checksums alone, not the .deb's.
    let senna = step(
        &|config, step| checkout_of(config, step, None),
        "a checkout of senna for the formula script",
    );
    let downloaded = step(
        &|_, step| {
            step == format!(
                "gh release download {TAG} --pattern '*.tar.gz.sha256' --dir \"$RUNNER_TEMP/sums\""
            )
        },
        "a download of the archives' checksums",
    );
    let tap = step(
        &|config, step| checkout_of(config, step, Some("jeffujioka/homebrew-tap")),
        "a checkout of the tap",
    );
    assert_eq!(
        configs[tap]["with"]["path"].as_str(),
        Some("homebrew-tap"),
        "the tap beside senna"
    );
    assert_eq!(
        configs[tap]["with"]["token"].as_str(),
        Some("${{ secrets.HOMEBREW_TAP_TOKEN }}"),
        "the tap checked out with its token"
    );
    let committed = step(
        &|_, step| step.contains("scripts/homebrew-formula.sh \"$GITHUB_REF_NAME\" "),
        "the formula committed to the tap",
    );
    let pushed = step(
        &|config, _| config["env"]["TAP_TOKEN"].as_str().is_some(),
        "the push to the tap",
    );
    assert_eq!(
        steps[pushed],
        "git -C homebrew-tap push \
         \"https://x-access-token:$TAP_TOKEN@github.com/jeffujioka/homebrew-tap.git\" HEAD"
    );
    assert!(
        senna < committed && downloaded < committed && tap < committed && committed < pushed,
        "the formula is rendered into the tap from the checksums, then pushed"
    );

    // Only the tap's checkout and push get the token: elsewhere it is read
    // alone as whether it is set.
    for (name, job) in workflow["jobs"].as_hash().unwrap() {
        for (index, config) in job["steps"].as_vec().unwrap().iter().enumerate() {
            let holds_token = ["env", "with"].iter().any(|key| {
                config[*key]
                    .as_hash()
                    .into_iter()
                    .flatten()
                    .any(|(_, value)| {
                        value.as_str().is_some_and(|value| {
                            value.contains("secrets.HOMEBREW_TAP_TOKEN")
                                && value != "${{ secrets.HOMEBREW_TAP_TOKEN != '' }}"
                        })
                    })
            });
            let pushes = name.as_str() == Some(job_name)
                && [tap, pushed]
                    .iter()
                    .any(|at| std::ptr::eq(configs[*at], config));
            assert_eq!(holds_token, pushes, "{name:?} step {index}: {config:?}");
            assert!(
                config["run"]
                    .as_str()
                    .is_none_or(|run| !run.contains("secrets.")),
                "{name:?} step {index}: no secret in a script"
            );
        }
    }

    // The commit step, run in a workspace of senna's script, the checksums
    // and a checked-out tap.
    let workspace = TempDir::new().unwrap();
    let root = workspace.path();
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    std::os::unix::fs::symlink(manifest_dir.join("scripts"), root.join("scripts")).unwrap();
    let sums = root.join("sums");
    fs::create_dir(&sums).unwrap();
    for target in RELEASE_TARGETS {
        let archive = format!("senna-v1.2.3-{target}.tar.gz");
        fs::write(
            sums.join(format!("{archive}.sha256")),
            format!("{}  {archive}\n", "a".repeat(64)),
        )
        .unwrap();
    }
    let git = |args: &[&str]| {
        let output = Command::new("git")
            .args(args)
            .current_dir(root)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap()
    };
    git(&["init", "-q", "homebrew-tap"]);
    git(&[
        "-C",
        "homebrew-tap",
        "-c",
        "user.name=tap",
        "-c",
        "user.email=tap@example.com",
        "commit",
        "-q",
        "--allow-empty",
        "-m",
        "tap",
    ]);
    let commit = || {
        let output = Command::new("bash")
            .args(["-eo", "pipefail", "-c", &steps[committed]])
            .current_dir(root)
            .env("GITHUB_REF_NAME", "v1.2.3")
            .env("RUNNER_TEMP", root)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "the commit step failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    };
    commit();
    let formula = Command::new(manifest_dir.join("scripts/homebrew-formula.sh"))
        .arg("v1.2.3")
        .arg(&sums)
        .output()
        .unwrap()
        .stdout;
    assert_eq!(
        fs::read(root.join("homebrew-tap/Formula/senna.rb")).unwrap(),
        formula,
        "the rendered formula as Formula/senna.rb"
    );
    let log = || git(&["-C", "homebrew-tap", "log", "--format=%an <%ae> %s"]);
    assert_eq!(
        log(),
        "github-actions[bot] <41898282+github-actions[bot]@users.noreply.github.com> \
         senna 1.2.3\ntap <tap@example.com> tap\n",
        "one commit of the formula by the actions bot"
    );
    assert_eq!(
        git(&["-C", "homebrew-tap", "status", "--porcelain"]),
        "",
        "nothing left uncommitted"
    );
    // A re-run finds the formula unchanged and commits nothing.
    let before = log();
    commit();
    assert_eq!(log(), before, "no commit of an unchanged formula");
}

#[test]
fn unset_tap_token_skips_the_tap_update() {
    let workflow = workflow("release.yml");
    let (_, homebrew) = tap_job(&workflow);
    assert!(
        homebrew["if"].is_badvalue() && homebrew["continue-on-error"].is_badvalue(),
        "the job runs, and passes, whatever the secret"
    );

    // The first step reads whether the token is set; every other step runs
    // on that alone.
    let all = homebrew["steps"].as_vec().unwrap();
    let check = &all[0];
    assert_eq!(check["id"].as_str(), Some("tap"));
    assert!(check["if"].is_badvalue(), "the check always runs");
    assert_eq!(
        check["env"]["TOKEN_SET"].as_str(),
        Some("${{ secrets.HOMEBREW_TAP_TOKEN != '' }}")
    );
    for (index, step) in all.iter().enumerate().skip(1) {
        assert_eq!(
            step["if"].as_str(),
            Some("steps.tap.outputs.set == 'true'"),
            "step {index} runs only with the token set"
        );
    }
    let unset = steps(homebrew, &tap_token_set(false));
    assert_eq!(unset.len(), 1, "the check alone runs with the token unset");

    let run_check = |token_set: &str| {
        let scratch = TempDir::new().unwrap();
        let outputs = scratch.path().join("outputs");
        let output = Command::new("bash")
            .args(["-eo", "pipefail", "-c", check["run"].as_str().unwrap()])
            .env("TOKEN_SET", token_set)
            .env("GITHUB_OUTPUT", &outputs)
            .output()
            .unwrap();
        assert!(output.status.success(), "the check passes on {token_set}");
        (
            fs::read_to_string(&outputs).unwrap(),
            String::from_utf8(output.stdout).unwrap(),
        )
    };
    let (outputs, stdout) = run_check("false");
    assert_eq!(outputs, "set=false\n");
    assert!(
        stdout.starts_with("::notice::") && stdout.contains("HOMEBREW_TAP_TOKEN"),
        "a notice of the skipped update: {stdout:?}"
    );
    let (outputs, stdout) = run_check("true");
    assert_eq!(outputs, "set=true\n");
    assert_eq!(stdout, "", "no notice with the token set");
}

/// The job of `workflow` that needs the one publishing the release, and its
/// name.
fn tap_job(workflow: &Yaml) -> (&str, &Yaml) {
    let jobs = workflow["jobs"].as_hash().unwrap();
    let (publish, _) = jobs
        .iter()
        .find(|(_, job)| {
            job["strategy"].is_badvalue()
                && commands(job, &Yaml::Null)
                    .contains(&format!("gh release edit {TAG} --draft=false"))
        })
        .expect("a job that publishes the release");
    let (name, job) = jobs
        .iter()
        .find(|(_, job)| job["needs"] == *publish)
        .expect("a job after the publish");
    (name.as_str().unwrap(), job)
}

/// The step conditions' values with `HOMEBREW_TAP_TOKEN` set or unset.
fn tap_token_set(set: bool) -> Yaml {
    let mut values = yaml_rust2::yaml::Hash::new();
    values.insert(
        Yaml::from_str("steps.tap.outputs.set"),
        Yaml::String(set.to_string()),
    );
    Yaml::Hash(values)
}

/// The workflow `.github/workflows/<file>`, parsed.
fn workflow(file: &str) -> Yaml {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join(".github/workflows")
        .join(file);
    let source = fs::read_to_string(&path).unwrap();
    YamlLoader::load_from_str(&source).unwrap().remove(0)
}

/// The job of `workflow` with a build matrix.
fn build_job(workflow: &Yaml) -> &Yaml {
    workflow["jobs"]
        .as_hash()
        .unwrap()
        .values()
        .find(|job| !job["strategy"]["matrix"].is_badvalue())
        .expect("a job with a build matrix")
}

/// The steps of `job` that run with the values `entry` holds, in order,
/// leaving out those whose `if` fails: a matrix entry for `matrix.<key>`
/// flags, the value of `<name>` for `<name> == '<value>'`.
fn steps<'a>(job: &'a Yaml, entry: &Yaml) -> Vec<&'a Yaml> {
    job["steps"]
        .as_vec()
        .expect("steps")
        .iter()
        .filter(|step| match step["if"].as_str() {
            None => true,
            Some(condition) => match condition.split_once(" == ") {
                Some((name, value)) => entry[name].as_str() == Some(value.trim_matches('\'')),
                None => match condition.strip_prefix('!') {
                    Some(key) => !matrix_flag(entry, key),
                    None => matrix_flag(entry, condition),
                },
            },
        })
        .collect()
}

/// What the [`steps`] of `job` run for the matrix `entry`, in order: each
/// step's `uses` or `run`, with `entry`'s values for its `${{ matrix.* }}`.
fn commands(job: &Yaml, entry: &Yaml) -> Vec<String> {
    steps(job, entry)
        .into_iter()
        .map(|step| {
            let command = step["uses"].as_str().or(step["run"].as_str()).unwrap();
            entry.as_hash().into_iter().flatten().fold(
                command.trim().to_owned(),
                |command, (key, value)| {
                    let value = match value {
                        Yaml::Boolean(value) => value.to_string(),
                        value => value.as_str().unwrap().to_owned(),
                    };
                    command.replace(
                        &format!("${{{{ matrix.{} }}}}", key.as_str().unwrap()),
                        &value,
                    )
                },
            )
        })
        .collect()
}

/// The boolean `entry` holds for the step condition `matrix.<key>`.
fn matrix_flag(entry: &Yaml, condition: &str) -> bool {
    let key = condition
        .strip_prefix("matrix.")
        .unwrap_or_else(|| panic!("a condition on a matrix flag, not {condition:?}"));
    entry[key]
        .as_bool()
        .unwrap_or_else(|| panic!("a boolean matrix.{key}"))
}

/// Whether `version` is an exact `<major>.<minor>.<patch>` version.
fn exact_version(version: &str) -> bool {
    let parts: Vec<&str> = version.split('.').collect();
    parts.len() == 3
        && parts
            .iter()
            .all(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()))
}

/// The keys of the mapping `yaml`, in order.
fn keys(yaml: &Yaml) -> Vec<&str> {
    yaml.as_hash()
        .expect("a mapping")
        .keys()
        .map(|key| key.as_str().unwrap())
        .collect()
}

/// The strings of the sequence `yaml`, in order.
fn strings(yaml: &Yaml) -> Vec<&str> {
    yaml.as_vec()
        .expect("a sequence")
        .iter()
        .map(|item| item.as_str().unwrap())
        .collect()
}

#[test]
fn crate_package_holds_only_build_files() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    // The developer's untracked files would stop a clean `cargo package`.
    let list = Command::new(env!("CARGO"))
        .args(["package", "--list", "--allow-dirty"])
        .current_dir(root)
        .output()
        .unwrap();
    assert!(
        list.status.success(),
        "cargo package --list failed: {}",
        String::from_utf8_lossy(&list.stderr)
    );
    let files = String::from_utf8(list.stdout).unwrap();
    let files: Vec<&str> = files.lines().collect();
    let build_file = |file: &&str| {
        [
            "Cargo.toml",
            "Cargo.lock",
            "README.md",
            "LICENSE",
            // Cargo adds these itself.
            "Cargo.toml.orig",
            ".cargo_vcs_info.json",
        ]
        .contains(file)
            || file.starts_with("src/")
    };
    let extra: Vec<&&str> = files.iter().filter(|file| !build_file(file)).collect();
    assert!(extra.is_empty(), "the crate package also holds {extra:#?}");
    for wanted in ["src/main.rs", "LICENSE"] {
        assert!(files.contains(&wanted), "the crate package holds {wanted}");
    }

    let manifest: toml::Table = fs::read_to_string(root.join("Cargo.toml"))
        .unwrap()
        .parse()
        .unwrap();
    for key in ["keywords", "categories", "readme", "homepage"] {
        assert!(
            manifest["package"].get(key).is_some(),
            "Cargo.toml's package has {key}"
        );
    }

    for entry in fs::read_dir(root.join(".github/workflows")).unwrap() {
        let path = entry.unwrap().path();
        assert!(
            !fs::read_to_string(&path).unwrap().contains("cargo publish"),
            "{} runs cargo publish",
            path.display()
        );
    }
}

#[test]
fn readme_lists_every_install_way() {
    let readme =
        fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("README.md")).unwrap();
    let (_, install) = readme
        .split_once("\n## Install\n")
        .expect("an Install section");
    let install = install.split("\n## ").next().unwrap();

    for wanted in [
        "brew install jeffujioka/tap/senna",
        "sudo apt install ./senna_<version>_<arch>.deb",
        "https://github.com/jeffujioka/senna/releases",
        "tar -xzf",
        "cargo install",
        "xattr -d com.apple.quarantine senna",
    ] {
        assert!(
            install.contains(wanted),
            "the Install section holds {wanted:?}"
        );
    }
    for target in RELEASE_TARGETS {
        assert!(
            install.contains(target),
            "the Install section names {target}"
        );
    }
}
