//! Installation: `cargo install` gives a `senna` binary, and the release
//! workflow builds one archive per release target on every push to `main`.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use tempfile::TempDir;
use yaml_rust2::{Yaml, YamlEmitter, YamlLoader};

/// The targets a release builds (D40).
const RELEASE_TARGETS: [&str; 4] = [
    "aarch64-apple-darwin",
    "aarch64-unknown-linux-gnu",
    "x86_64-apple-darwin",
    "x86_64-unknown-linux-gnu",
];
/// The release targets built against an old glibc rather than the runner's.
const LINUX_TARGETS: [&str; 2] = ["aarch64-unknown-linux-gnu", "x86_64-unknown-linux-gnu"];
/// The glibc the Linux binaries are built and checked against, and the
/// glibc their `.deb` packages depend on.
const GLIBC: &str = "2.17";
/// The macOS runner label: GitHub's own alias, which never retires the way
/// `macos-14` did on 2 November 2026.
const MACOS_RUNNER: &str = "macos-latest";
/// The release's tag, as a workflow run step names it.
const TAG: &str = "\"$TAG\"";
/// The tag check of every build.
const TAG_CHECK: &str = "Check the tag is v<the version being built>";
/// The build's step that sets an RC's version in its workspace.
const RC_SET: &str = "Set the RC version";
/// The tag job's step that names the tag its push builds.
const NAMING: &str = "Name the tag this push builds";
/// The tag job's step that tags the pushed commit and drafts the release.
const DRAFTING: &str = "Tag the pushed commit and draft its pre-release";
/// The build's step that checks a `.deb` depends on glibc alone, at [`GLIBC`].
const DEB_CHECK: &str = "Check the .deb depends on glibc 2.17 alone";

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
fn release_builds_four_targets() {
    let workflow = workflow("release.yml");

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
    // default input of its own. The jobs after the tag job read its tag.
    assert_eq!(
        keys(&workflow["jobs"]),
        [
            "release",
            "release-pr",
            "tag",
            "build",
            "publish",
            "homebrew"
        ]
    );
    assert!(workflow["env"].is_badvalue(), "no workflow-wide env");
    let tag_env = with_values(&Yaml::Null, &[("TAG", "${{ needs.tag.outputs.tag }}")]);
    for (name, job) in jobs {
        if matches!(name.as_str(), Some("release" | "release-pr" | "tag")) {
            assert!(job["env"].is_badvalue(), "{name:?}: no job-wide env");
        } else {
            assert_eq!(job["env"], tag_env, "{name:?}: the tag job's tag alone");
        }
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

    // Drafted first by the tag job, so no build failure leaves a public,
    // partial release; a re-run keeps the draft it made before.
    assert_eq!(needs(build), ["tag"]);
    assert_eq!(
        build["if"].as_str(),
        Some("needs.tag.outputs.tag != ''"),
        "no build when the push names no tag"
    );
    let rc = with_values(&Yaml::Null, &[("steps.tag.outputs.rc", "true")]);
    assert!(
        commands(&workflow["jobs"]["tag"], &rc)
            .iter()
            .flat_map(|run| run.lines())
            .any(|line| {
                line.trim().starts_with(&format!(
                    "gh release view {TAG} || gh release create {TAG} "
                )) && line.split_whitespace().any(|word| word == "--draft")
            }),
        "the builds upload to a draft release, created once"
    );
    let build_name = build_name.as_str().unwrap();
    assert!(
        jobs.values()
            .filter(|job| needs(job).contains(&build_name))
            .any(|job| commands(job, &Yaml::Null)
                .iter()
                .any(|run| run.starts_with(&format!("gh release edit {TAG} --draft=false")))),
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
                &|step| {
                    step == format!("cargo zigbuild --release --locked --target {target}.{GLIBC}")
                },
                "a release build against the pinned glibc",
            );
            let checked = step(
                &|step| step.contains("objdump -T") && step.contains(&format!("GLIBC_{GLIBC}")),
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
        let archive = format!("\"senna-$TAG-{target}.tar.gz\"");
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
        // release-plz releases only the commit of a merged release PR.
        ("pull-requests", "read"),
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

        let archive = format!("\"senna-$TAG-{target}.tar.gz\"");
        let sum = format!("\"senna-$TAG-{target}.tar.gz.sha256\"");
        let packaged = step(
            &|step| step.starts_with(&format!("tar -czf {archive} ")),
            "the archive",
        );
        // `<hex>  <archive>`, the archive named as uploaded, not by a path.
        let summed = step(
            &|step| step == format!("shasum -a 256 {archive} > {sum}"),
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
            Some(format!("senna-${{{{ env.TAG }}}}-{target}.tar.gz")),
            "{target}: the archive is attested"
        );
        let uploaded = step(
            &|step| {
                // The names are matched with the spaces around them, so one
                // is not taken for the start of another.
                step.starts_with(&format!("gh release upload {TAG} "))
                    && step.contains(&format!(" {archive} "))
                    && step.contains(&format!(" {sum} "))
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
fn stable_tag_differing_from_cargo_toml_stops_the_build() {
    let workflow = workflow("release.yml");
    let build = build_job(&workflow);

    // Checked on the checked-out Cargo.toml, before any asset is uploaded.
    for entry in build["strategy"]["matrix"]["include"].as_vec().unwrap() {
        let target = entry["target"].as_str().unwrap();
        let configs = steps(build, entry);
        let position = |wanted: &dyn Fn(&Yaml) -> bool, what: &str| {
            configs
                .iter()
                .position(|config| wanted(config))
                .unwrap_or_else(|| panic!("{target}: {what} in {configs:#?}"))
        };
        let checkout = position(
            &|config| {
                config["uses"]
                    .as_str()
                    .is_some_and(|uses| uses.starts_with("actions/checkout@"))
            },
            "the checkout",
        );
        let checked = position(
            &|config| config["name"].as_str() == Some(TAG_CHECK),
            "the tag check",
        );
        let uploaded = position(
            &|config| {
                config["run"]
                    .as_str()
                    .is_some_and(|run| run.contains("gh release upload "))
            },
            "an upload",
        );
        assert!(
            checkout < checked && checked < uploaded,
            "{target}: the tag is checked after the checkout, before any upload"
        );
    }

    // The check itself, run against a crate at 0.1.1 whose dependencies
    // carry the tag's version, with the repository's scripts beside it.
    let crate_dir = TempDir::new().unwrap();
    fs::write(
        crate_dir.path().join("Cargo.toml"),
        "[package]\n\
         name = \"crate\"\n\
         version = \"0.1.1\"\n\
         \n\
         [dependencies]\n\
         one = { version = \"0.1.2\" }\n\
         \n\
         [dependencies.two]\n\
         version = \"0.1.2\"\n",
    )
    .unwrap();
    std::os::unix::fs::symlink(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("scripts"),
        crate_dir.path().join("scripts"),
    )
    .unwrap();
    let check = |tag: &str| {
        run_step(
            step_named(build, TAG_CHECK)["run"].as_str().unwrap(),
            crate_dir.path(),
            &[("TAG", tag)],
        )
    };
    let stopped = check("v0.1.2");
    assert!(!stopped.status.success(), "v0.1.2 stops a build of 0.1.1");
    assert!(
        String::from_utf8(stopped.stdout)
            .unwrap()
            .lines()
            .any(|line| line.starts_with("::error::")),
        "with an error"
    );
    let passed = check("v0.1.1");
    assert!(passed.status.success(), "v0.1.1 builds 0.1.1: {passed:?}");
}

#[test]
fn rc_tag_matching_set_version_passes() {
    let workflow = workflow("release.yml");
    let build = build_job(&workflow);
    let is_set = |config: &&Yaml| config["name"].as_str() == Some(RC_SET);

    // An RC's version is set after the checkout, before the tag check.
    for entry in build["strategy"]["matrix"]["include"].as_vec().unwrap() {
        let target = entry["target"].as_str().unwrap();
        let configs = steps(
            build,
            &with_values(entry, &[("needs.tag.outputs.rc", "true")]),
        );
        let checkout = configs.iter().position(|config| {
            config["uses"]
                .as_str()
                .is_some_and(|uses| uses.starts_with("actions/checkout@"))
        });
        let set = configs.iter().position(is_set);
        let checked = configs
            .iter()
            .position(|config| config["name"].as_str() == Some(TAG_CHECK));
        assert!(
            matches!(
                (checkout, set, checked),
                (Some(checkout), Some(set), Some(checked)) if checkout < set && set < checked
            ),
            "{target}: the RC version is set after the checkout, before the tag check in {configs:#?}"
        );
        let stable = with_values(entry, &[("needs.tag.outputs.rc", "false")]);
        assert!(
            !steps(build, &stable).iter().any(is_set),
            "{target}: a stable build keeps Cargo.toml's version"
        );
    }

    // The set step and then the check, run in a crate at 0.1.1 with the
    // repository's scripts beside it.
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let crate_dir = TempDir::new().unwrap();
    for file in ["Cargo.toml", "Cargo.lock"] {
        fs::copy(root.join(file), crate_dir.path().join(file)).unwrap();
    }
    std::os::unix::fs::symlink(root.join("scripts"), crate_dir.path().join("scripts")).unwrap();
    // At 0.1.1 whatever version this test runs at: an RC build runs it at
    // its RC version.
    for (what, script) in [
        ("0.1.1", "scripts/crate-version.sh 0.1.1"),
        (RC_SET, step_named(build, RC_SET)["run"].as_str().unwrap()),
        (
            TAG_CHECK,
            step_named(build, TAG_CHECK)["run"].as_str().unwrap(),
        ),
    ] {
        let output = run_step(script, crate_dir.path(), &[("TAG", "v0.1.2-rc.1")]);
        assert!(output.status.success(), "{what} failed: {output:?}");
    }
    let version = run_step("scripts/crate-version.sh", crate_dir.path(), &[]);
    assert_eq!(String::from_utf8(version.stdout).unwrap(), "0.1.2-rc.1\n");
}

#[test]
#[ignore = "runs a full release build"]
fn rc_binary_reports_rc_version() {
    let workflow = workflow("release.yml");
    let build = build_job(&workflow);
    let repo = CrateRepo::new("0.1.1");
    let head = repo.git(&["rev-parse", "HEAD"]);

    let set = run_step(
        step_named(build, RC_SET)["run"].as_str().unwrap(),
        repo.path(),
        &[("TAG", "v0.1.2-rc.1")],
    );
    assert!(set.status.success(), "the set step failed: {set:?}");
    assert_eq!(
        senna_versions(repo.path()),
        ("0.1.2-rc.1".to_owned(), "0.1.2-rc.1".to_owned())
    );
    let target = repo.worktrees.path().join("target");
    let built = Command::new(env!("CARGO"))
        .args(["build", "--release", "--locked"])
        .current_dir(repo.path())
        .env("CARGO_TARGET_DIR", &target)
        .output()
        .unwrap();
    assert!(
        built.status.success(),
        "cargo build failed: {}",
        String::from_utf8_lossy(&built.stderr)
    );
    let version = Command::new(target.join("release").join("senna"))
        .arg("--version")
        .output()
        .unwrap();
    assert!(version.status.success());
    assert_eq!(
        String::from_utf8(version.stdout).unwrap(),
        "senna 0.1.2-rc.1\n"
    );

    // The version is set in the workspace alone: nothing is committed.
    assert!(
        repo.git(&["show", "HEAD:Cargo.toml"])
            .lines()
            .any(|line| line == "version = \"0.1.1\""),
        "the commit keeps 0.1.1"
    );
    assert_eq!(repo.git(&["rev-parse", "HEAD"]), head);
    for step in build["steps"].as_vec().unwrap() {
        let run = step["run"].as_str().unwrap_or_default();
        assert!(
            !run.contains("git commit") && !run.contains("git push"),
            "no build step commits or pushes: {run}"
        );
    }
}

#[test]
fn hand_pushed_tag_starts_nothing() {
    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join(".github/workflows");
    for entry in fs::read_dir(folder).unwrap() {
        let file = entry.unwrap().file_name().into_string().unwrap();
        let trigger = &workflow(&file)["on"];
        for event in [
            "workflow_dispatch",
            "release",
            "create",
            "repository_dispatch",
            "schedule",
        ] {
            assert!(
                !keys(trigger).contains(&event),
                "{file}: started by {event}"
            );
        }
        assert!(
            trigger["push"]["tags"].is_badvalue(),
            "{file}: started by a pushed tag"
        );
    }

    let trigger = &workflow("release.yml")["on"];
    assert_eq!(keys(trigger), ["push"], "the release runs on push alone");
    assert_eq!(
        keys(&trigger["push"]),
        ["branches"],
        "a push of branches alone"
    );
    assert_eq!(strings(&trigger["push"]["branches"]), ["main"]);
}

#[test]
fn second_push_waits_for_the_first() {
    let workflow = workflow("release.yml");
    let concurrency = &workflow["concurrency"];
    assert_eq!(concurrency["group"].as_str(), Some("release"), "one group");
    assert_eq!(
        concurrency["cancel-in-progress"].as_bool(),
        Some(false),
        "the running run ends before the next starts"
    );
    for (name, job) in workflow["jobs"].as_hash().unwrap() {
        assert!(
            job["concurrency"].is_badvalue(),
            "{name:?}: the whole run waits, not one job"
        );
    }
}

#[test]
fn rc_is_a_prerelease_with_every_asset() {
    let workflow = workflow("release.yml");
    let tag = &workflow["jobs"]["tag"];
    assert_eq!(needs(tag), ["release"], "the tag job follows the release");
    assert_eq!(
        tag["outputs"]["tag"].as_str(),
        Some("${{ steps.tag.outputs.tag }}")
    );
    let configs = steps(
        tag,
        &with_values(&Yaml::Null, &[("steps.tag.outputs.rc", "true")]),
    );
    let position = |wanted: &dyn Fn(&Yaml) -> bool, what: &str| {
        configs
            .iter()
            .position(|config| wanted(config))
            .unwrap_or_else(|| panic!("{what} in {configs:#?}"))
    };
    // Every tag, for the count of the RC tags.
    let checkout = position(
        &|config| {
            config["uses"]
                .as_str()
                .is_some_and(|uses| uses.starts_with("actions/checkout@"))
                && config["with"]["fetch-depth"].as_i64() == Some(0)
        },
        "a checkout of the whole history",
    );
    let installed = position(
        &|config| {
            config["uses"]
                .as_str()
                .is_some_and(|uses| uses.starts_with("taiki-e/install-action@"))
                && config["with"]["tool"]
                    .as_str()
                    .and_then(|tool| tool.strip_prefix("release-plz@"))
                    .is_some_and(exact_version)
        },
        "release-plz at a pinned version",
    );
    let named = position(
        &|config| config["name"].as_str() == Some(NAMING),
        "the naming",
    );
    let drafted = position(
        &|config| config["name"].as_str() == Some(DRAFTING),
        "the draft",
    );
    assert!(
        checkout < installed && installed < named && named < drafted,
        "the tag is named with release-plz, then tagged and drafted"
    );
    assert_eq!(configs[named]["id"].as_str(), Some("tag"));
    assert_eq!(
        configs[drafted]["env"]["TAG"].as_str(),
        Some("${{ steps.tag.outputs.tag }}")
    );
    assert_eq!(
        steps(tag, &Yaml::Null).len(),
        configs.len() - 1,
        "no draft when the push names no RC"
    );

    // The draft step, run on a pushed commit that has no tag yet.
    let repo = CrateRepo::new("0.1.1");
    let calls = drafted_calls(&repo, "v0.1.2-rc.1", &[]);
    assert_eq!(
        calls,
        "api repos/jeffujioka/senna/git/refs -f ref=refs/tags/v0.1.2-rc.1 -f sha=0123abc\n\
         release view v0.1.2-rc.1\n\
         release create v0.1.2-rc.1 --verify-tag --draft --prerelease --generate-notes\n"
    );

    // Every asset of a stable release, uploaded and attested.
    let build = build_job(&workflow);
    for entry in build["strategy"]["matrix"]["include"].as_vec().unwrap() {
        let target = entry["target"].as_str().unwrap();
        let mut assets = vec![format!("\"senna-$TAG-{target}.tar.gz\"")];
        let mut subjects = vec![format!("senna-${{{{ env.TAG }}}}-{target}.tar.gz")];
        if LINUX_TARGETS.contains(&target) {
            assets.push("\"$DEB\"".to_owned());
            subjects.push("${{ env.DEB }}".to_owned());
        }
        let commands = commands(build, entry);
        let uploaded: Vec<&str> = commands
            .iter()
            .filter_map(|step| step.strip_prefix(&format!("gh release upload {TAG} ")))
            .flat_map(str::split_whitespace)
            .collect();
        for asset in &assets {
            let sum = format!("{}.sha256\"", asset.trim_end_matches('"'));
            for name in [asset, &sum] {
                assert!(
                    uploaded.contains(&name.as_str()),
                    "{target}: {name} uploaded"
                );
            }
        }
        let attested: Vec<String> = steps(build, entry)
            .iter()
            .filter(|config| {
                config["uses"]
                    .as_str()
                    .is_some_and(|uses| uses.starts_with("actions/attest-build-provenance@"))
            })
            .map(|config| {
                config["with"]["subject-path"]
                    .as_str()
                    .unwrap()
                    .replace("${{ matrix.target }}", target)
            })
            .collect();
        assert_eq!(attested, subjects, "{target}: every asset attested");
    }

    // Public, and never the latest release.
    let published = publish_step(&workflow);
    assert_eq!(
        published["env"]["LATEST"].as_str(),
        Some("${{ needs.tag.outputs.rc == 'false' }}")
    );
    assert_eq!(
        published_calls(&workflow, "v0.1.2-rc.1", "false"),
        "release edit v0.1.2-rc.1 --draft=false --latest=false\n"
    );
}

#[test]
fn rc_leaves_crates_io_alone() {
    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join(".github/workflows");
    for entry in fs::read_dir(folder).unwrap() {
        let file = entry.unwrap().file_name().into_string().unwrap();
        let workflow = workflow(&file);
        for (name, job) in workflow["jobs"].as_hash().unwrap() {
            // The release job alone releases the merged release PR.
            let releases = file == "release.yml" && name.as_str() == Some("release");
            for step in job["steps"].as_vec().unwrap() {
                let uses = step["uses"].as_str().unwrap_or_default();
                let run = step["run"].as_str().unwrap_or_default();
                // release-plz/action without a command releases too.
                assert!(
                    !uses.starts_with("release-plz/action")
                        || releases
                        || step["with"]["command"]
                            .as_str()
                            .is_some_and(|command| command != "release"),
                    "{file} {name:?}: {step:?}"
                );
                assert!(
                    !run.contains("cargo publish") && !run.contains("release-plz release"),
                    "{file} {name:?}: {run}"
                );
                let read: Vec<&str> = ["env", "with"]
                    .iter()
                    .flat_map(|key| step[*key].as_hash().into_iter().flatten())
                    .flat_map(|(key, value)| [key.as_str(), value.as_str()])
                    .flatten()
                    .chain([run])
                    .collect();
                assert!(
                    releases
                        || !read
                            .iter()
                            .any(|text| text.contains("CARGO_REGISTRY_TOKEN")),
                    "{file} {name:?}: no registry token in {step:?}"
                );
            }
        }
    }

    // The RC's name comes from release-plz's update alone.
    let script =
        fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("scripts/rc-tag.sh"))
            .unwrap();
    let runs: Vec<&str> = script
        .lines()
        .filter(|line| !line.trim_start().starts_with('#') && line.contains("release-plz"))
        .collect();
    assert!(!runs.is_empty(), "rc-tag.sh runs release-plz");
    for line in runs {
        assert!(line.contains("release-plz update"), "{line}");
    }
}

#[test]
fn rc_leaves_the_tap_alone() {
    let workflow = workflow("release.yml");
    let homebrew = tap_job(&workflow);
    assert!(needs(homebrew).contains(&"publish"), "after the publish");
    assert!(
        homebrew["if"].as_str().is_some_and(|condition| condition
            .split(" && ")
            .any(|term| term == "needs.tag.outputs.rc == 'false'")),
        "a stable release alone"
    );
    assert_eq!(
        workflow["jobs"]["tag"]["outputs"]["rc"].as_str(),
        Some("${{ steps.tag.outputs.rc }}")
    );

    // An RC names itself an RC.
    let repo = CrateRepo::new("0.1.1");
    repo.tag("v0.1.1");
    repo.change("src/main.rs", "fix: keep the banner width");
    repo.tag("v0.1.2-rc.1");
    assert_eq!(named_tag(&repo, &[]), "tag=v0.1.2-rc.1\nrc=true\n");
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

    // No release-plz on the naming step's PATH: the tag at HEAD alone names
    // the RC, and the draft step finds both the tag and the draft.
    assert_eq!(named_tag(&repo, &[]), "tag=v0.1.2-rc.2\nrc=true\n");
    assert_eq!(
        drafted_calls(&repo, "v0.1.2-rc.2", &[("GH_RELEASE_EXISTS", "1")]),
        "release view v0.1.2-rc.2\n"
    );
    assert_eq!(
        repo.git(&["tag", "--list", "v0.1.2-rc.*"]),
        "v0.1.2-rc.1\nv0.1.2-rc.2\n"
    );
}

#[test]
fn merged_release_pr_releases_its_version() {
    let workflow = workflow("release.yml");
    let release = &workflow["jobs"]["release"];

    // Both release-plz steps release, with the release-plz that names the RCs.
    let installed = release_plz_version(&workflow);
    let releasing: Vec<&str> = release["steps"]
        .as_vec()
        .unwrap()
        .iter()
        .filter(|step| step["uses"].as_str() == Some("release-plz/action@v0.5"))
        .map(|step| {
            assert_eq!(
                step["with"]["command"].as_str(),
                Some("release"),
                "{step:?}"
            );
            assert_eq!(
                step["with"]["version"].as_str(),
                Some(installed.as_str()),
                "{step:?}"
            );
            step["id"].as_str().unwrap()
        })
        .collect();
    assert_eq!(releasing, ["registry", "trusted"]);

    // The released tag, from whichever of them ran; none on any other push.
    let stable = step_with_id(release, "stable");
    assert_eq!(
        stable["env"]["RELEASES"].as_str(),
        Some("${{ steps.registry.outputs.releases || steps.trusted.outputs.releases }}")
    );
    // No release-plz release and no stable tag: no tag.
    let repo = CrateRepo::new("0.1.1");
    let released = r#"[{"package_name":"senna","prs":[],"tag":"v0.1.1","version":"0.1.1"}]"#;
    for (releases, written) in [(released, "tag=v0.1.1\n"), ("[]", "tag=\n"), ("", "tag=\n")] {
        assert_eq!(stable_tag(&repo, releases, "HEAD"), written, "{releases:?}");
    }
    assert_eq!(
        release["outputs"]["tag"].as_str(),
        Some("${{ steps.stable.outputs.tag }}")
    );

    // The tag job builds the released tag.
    let tag = &workflow["jobs"]["tag"];
    assert_eq!(needs(tag), ["release"]);
    assert_eq!(
        step_named(tag, NAMING)["env"]["STABLE"].as_str(),
        Some("${{ needs.release.outputs.tag }}")
    );

    // release-plz publishes, tags and creates the GitHub release with the
    // version's changelog section, its default text.
    let config: toml::Table =
        fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("release-plz.toml"))
            .unwrap()
            .parse()
            .unwrap();
    let packages = config
        .get("package")
        .and_then(toml::Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(toml::Value::as_table);
    for table in config["workspace"].as_table().into_iter().chain(packages) {
        assert!(!table.contains_key("git_release_body"), "{table:?}");
        for key in ["git_tag_enable", "git_release_enable", "publish"] {
            assert_ne!(
                table.get(key).and_then(toml::Value::as_bool),
                Some(false),
                "{key}"
            );
        }
    }
}

#[test]
fn rerun_finishes_the_stable_release() {
    // The release job's checkout of the pushed commit holds every tag.
    let workflow = workflow("release.yml");
    let checkout = &workflow["jobs"]["release"]["steps"][0];
    assert_eq!(checkout["uses"].as_str(), Some("actions/checkout@v4"));
    assert_eq!(checkout["with"]["fetch-depth"].as_i64(), Some(0));

    // A re-run of the release push: release-plz finds its tag and releases
    // nothing, and the step names the tag on the pushed commit.
    let repo = CrateRepo::new("0.1.0");
    repo.change("src/main.rs", "fix: keep the banner width");
    let set = run_step("scripts/crate-version.sh 0.1.1", repo.path(), &[]);
    assert!(set.status.success(), "{set:?}");
    repo.git(&["commit", "-q", "-am", "chore: release v0.1.1"]);
    for releases in ["[]", ""] {
        assert_eq!(stable_tag(&repo, releases, "HEAD"), "tag=\n", "untagged");
    }
    repo.tag("v0.1.1");
    for releases in ["[]", ""] {
        assert_eq!(stable_tag(&repo, releases, "HEAD"), "tag=v0.1.1\n");
    }

    // The release PR merged with a merge commit over the tagged commit.
    let merge = repo.git(&[
        "commit-tree",
        "-m",
        "Merge pull request #2 from release-plz",
        "-p",
        "HEAD~1",
        "-p",
        "HEAD",
        "HEAD^{tree}",
    ]);
    assert_eq!(
        stable_tag(&repo, "[]", merge.trim()),
        "tag=v0.1.1\n",
        "merge"
    );

    // A later ordinary push releases nothing.
    repo.change("src/main.rs", "fix: keep the banner height");
    assert_eq!(stable_tag(&repo, "[]", "HEAD"), "tag=\n", "later push");
}

/// What the release job's stable step writes to `GITHUB_OUTPUT` in `repo`,
/// with release-plz's `releases` and the pushed commit `sha`.
fn stable_tag(repo: &CrateRepo, releases: &str, sha: &str) -> String {
    let workflow = workflow("release.yml");
    let sha = repo.git(&["rev-parse", sha]);
    let mut env = GIT_ENV.to_vec();
    env.extend([("RELEASES", releases), ("GITHUB_SHA", sha.trim())]);
    step_outputs(
        step_with_id(&workflow["jobs"]["release"], "stable"),
        repo.path(),
        &env,
    )
    .0
}

#[test]
fn merged_release_pr_publishes_no_rc() {
    let workflow = workflow("release.yml");
    let tag = &workflow["jobs"]["tag"];

    // No scripts/ here: the stable tag is named before rc-tag.sh could run.
    let empty = TempDir::new().unwrap();
    let (outputs, stdout) = step_outputs(
        step_named(tag, NAMING),
        empty.path(),
        &[("STABLE", "v0.2.0")],
    );
    assert_eq!(outputs, "tag=v0.2.0\nrc=false\n");
    assert_eq!(stdout, "", "no notice");

    let stable = with_values(&Yaml::Null, &[("steps.tag.outputs.rc", "false")]);
    assert!(
        steps(tag, &stable)
            .iter()
            .all(|step| step["name"].as_str() != Some(DRAFTING)),
        "no RC tagged or drafted"
    );
    let build = build_job(&workflow);
    for entry in build["strategy"]["matrix"]["include"].as_vec().unwrap() {
        let entry = with_values(entry, &[("needs.tag.outputs.rc", "false")]);
        assert!(
            steps(build, &entry)
                .iter()
                .all(|step| step["name"].as_str() != Some(RC_SET)),
            "{entry:?}: no RC version set"
        );
    }
}

#[test]
fn unset_app_credentials_skip_the_release_pr() {
    let workflow = workflow("release.yml");
    let jobs = &workflow["jobs"];
    let release = &jobs["release"];
    let secrets = step_with_id(release, "secrets");
    assert_eq!(
        secrets["env"]["APP_SET"].as_str(),
        Some("${{ secrets.APP_ID != '' && secrets.APP_PRIVATE_KEY != '' }}")
    );
    let scratch = TempDir::new().unwrap();
    let (outputs, stdout) = step_outputs(
        secrets,
        scratch.path(),
        &[("CARGO_SET", "true"), ("APP_SET", "false")],
    );
    assert_eq!(outputs, "cargo=true\napp=false\n");
    assert_eq!(
        stdout,
        "::notice::APP_ID or APP_PRIVATE_KEY is not set, so the release PR and the Homebrew tap are not updated\n"
    );
    let (outputs, stdout) = step_outputs(
        secrets,
        scratch.path(),
        &[("CARGO_SET", "true"), ("APP_SET", "true")],
    );
    assert_eq!(outputs, "cargo=true\napp=true\n");
    assert_eq!(stdout, "", "no notice with the App set");
    assert_eq!(
        release["outputs"]["app"].as_str(),
        Some("${{ steps.secrets.outputs.app }}")
    );

    let release_pr = &jobs["release-pr"];
    assert_eq!(needs(release_pr), ["release"]);
    assert_eq!(
        release_pr["if"].as_str(),
        Some("needs.release.outputs.app == 'true'")
    );

    // The RC publishes whatever the App credentials.
    for name in ["tag", "build", "publish"] {
        let mut text = String::new();
        YamlEmitter::new(&mut text).dump(&jobs[name]).unwrap();
        assert!(!text.contains("outputs.app"), "{name}: {text}");
    }
}

#[test]
#[ignore = "runs release-plz"]
fn merged_fix_updates_the_release_pr() {
    // The App's PR, unlike one of the run's own token, starts CI.
    assert!(workflow("ci.yml")["on"]["pull_request"].is_null());
    let workflow = workflow("release.yml");
    let release_pr = &workflow["jobs"]["release-pr"];
    assert_eq!(
        step_with_id(release_pr, "token")["uses"].as_str(),
        Some("actions/create-github-app-token@v2")
    );
    let opening: Vec<&Yaml> = release_pr["steps"]
        .as_vec()
        .unwrap()
        .iter()
        .filter(|step| step["uses"].as_str() == Some("release-plz/action@v0.5"))
        .collect();
    assert_eq!(opening.len(), 1, "{release_pr:?}");
    let opening = opening[0];
    assert_eq!(opening["with"]["command"].as_str(), Some("release-pr"));
    assert_eq!(
        opening["with"]["version"].as_str(),
        Some(release_plz_version(&workflow).as_str())
    );
    assert_eq!(
        opening["env"]["GITHUB_TOKEN"].as_str(),
        Some("${{ steps.token.outputs.token }}")
    );
    let repo = CrateRepo::new("0.1.1");
    repo.tag("v0.1.1");
    let released = repo.released("v0.1.1");
    repo.change("src/main.rs", "fix: keep the banner width");
    let changelog = repo.release_pr(Some(&released));
    assert_eq!(
        senna_versions(repo.path()),
        ("0.1.2".to_owned(), "0.1.2".to_owned())
    );
    let section = changelog_section(&changelog, "0.1.2");
    assert!(section.contains("Keep the banner width"), "{changelog}");
}

#[test]
#[ignore = "runs release-plz"]
fn ordinary_merge_makes_no_stable_release() {
    // The stable step names no tag when release-plz released nothing.
    let repo = CrateRepo::new("0.1.1");
    repo.tag("v0.1.1");
    let released = repo.released("v0.1.1");
    repo.change("src/main.rs", "fix: keep the banner width");
    repo.change("src/main.rs", "feat: add a flag");
    assert_eq!(stable_tag(&repo, "[]", "HEAD"), "tag=\n");
    let config: toml::Table =
        fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("release-plz.toml"))
            .unwrap()
            .parse()
            .unwrap();
    assert_eq!(config["workspace"]["release_always"].as_bool(), Some(false));

    // The release PR lists the feature, still at the fix's version.
    let changelog = repo.release_pr(Some(&released));
    assert_eq!(
        senna_versions(repo.path()),
        ("0.1.2".to_owned(), "0.1.2".to_owned())
    );
    let section = changelog_section(&changelog, "0.1.2");
    assert!(section.contains("Add a flag"), "{changelog}");
}

#[test]
#[ignore = "runs release-plz"]
fn release_pr_lists_only_what_users_notice() {
    let repo = CrateRepo::new("0.1.1");
    repo.tag("v0.1.1");
    let released = repo.released("v0.1.1");
    repo.change("src/main.rs", "perf(banner): draw the art once");
    repo.change("src/main.rs", "fix: keep the banner width");
    repo.change("src/main.rs", "feat(cli): show a sample of each style");
    repo.change("README.md", "feat: add a flag\n\nchangelog: skip");
    repo.change("src/main.rs", "refactor(compose): split the layout");
    repo.change("README.md", "docs(readme): fix a typo");
    repo.change("src/main.rs", "test: cover the panel");
    repo.change(".github/workflows/ci.yml", "ci: cache the toolchain");
    repo.change("README.md", "chore: bump a dependency");

    let changelog = repo.release_pr(Some(&released));
    let section = changelog_section(&changelog, "0.1.2");
    let lines: Vec<&str> = section
        .lines()
        .filter(|line| line.starts_with('#') || line.starts_with('-'))
        .collect();
    assert_eq!(
        lines,
        [
            "### Added",
            "- Show a sample of each style",
            "### Fixed",
            "- Keep the banner width",
            "### Faster",
            "- Draw the art once",
        ],
        "{changelog}"
    );
}

/// The `## [<version>]` section of `changelog`, up to the next section.
fn changelog_section<'a>(changelog: &'a str, version: &str) -> &'a str {
    let heading = format!("## [{version}]");
    let start = changelog
        .find(&heading)
        .unwrap_or_else(|| panic!("a section {heading}: {changelog}"));
    let rest = &changelog[start + heading.len()..];
    &rest[..rest.find("\n## [").unwrap_or(rest.len())]
}

/// The release-plz version the tag job installs.
fn release_plz_version(workflow: &Yaml) -> String {
    workflow["jobs"]["tag"]["steps"]
        .as_vec()
        .unwrap()
        .iter()
        .find_map(|step| step["with"]["tool"].as_str()?.strip_prefix("release-plz@"))
        .expect("the tag job's release-plz")
        .to_owned()
}

#[test]
fn first_publish_uses_registry_token() {
    let workflow = workflow("release.yml");
    let release = &workflow["jobs"]["release"];
    let secrets = step_with_id(release, "secrets");
    assert_eq!(
        secrets["env"]["CARGO_SET"].as_str(),
        Some("${{ secrets.CARGO_REGISTRY_TOKEN != '' }}")
    );
    let scratch = TempDir::new().unwrap();
    assert_eq!(
        step_outputs(
            secrets,
            scratch.path(),
            &[("CARGO_SET", "true"), ("APP_SET", "true")]
        )
        .0,
        "cargo=true\napp=true\n"
    );

    assert_eq!(publishing(release, "true"), ["registry"]);
    let env = &step_with_id(release, "registry")["env"];
    assert_eq!(
        env["CARGO_REGISTRY_TOKEN"].as_str(),
        Some("${{ secrets.CARGO_REGISTRY_TOKEN }}")
    );
    assert_eq!(env["GITHUB_TOKEN"].as_str(), Some("${{ github.token }}"));
}

#[test]
fn later_publishes_use_trusted_publishing() {
    let workflow = workflow("release.yml");
    let release = &workflow["jobs"]["release"];
    let scratch = TempDir::new().unwrap();
    assert_eq!(
        step_outputs(
            step_with_id(release, "secrets"),
            scratch.path(),
            &[("CARGO_SET", "false"), ("APP_SET", "true")]
        )
        .0,
        "cargo=false\napp=true\n"
    );

    assert_eq!(publishing(release, "false"), ["trusted"]);
    let env = &step_with_id(release, "trusted")["env"];
    assert!(env["CARGO_REGISTRY_TOKEN"].is_badvalue(), "{env:?}");
    assert_eq!(env["GITHUB_TOKEN"].as_str(), Some("${{ github.token }}"));
    // The OIDC token crates.io trusts.
    assert_eq!(workflow["permissions"]["id-token"].as_str(), Some("write"));
}

#[test]
fn no_crates_io_credential_fails_the_stable_release() {
    let workflow = workflow("release.yml");
    let jobs = &workflow["jobs"];
    for step in jobs["release"]["steps"].as_vec().unwrap() {
        assert!(step["continue-on-error"].is_badvalue(), "{step:?}");
    }
    assert!(jobs["release"]["continue-on-error"].is_badvalue());

    // A failed release-plz release stops every job after it.
    for (job, before) in [
        ("tag", "release"),
        ("build", "tag"),
        ("publish", "build"),
        ("homebrew", "publish"),
    ] {
        assert!(needs(&jobs[job]).contains(&before), "{job} needs {before}");
        let condition = jobs[job]["if"].as_str().unwrap_or_default();
        for status in ["always()", "cancelled()", "failure()"] {
            assert!(!condition.contains(status), "{job}: {condition}");
        }
    }
}

#[test]
fn stable_release_becomes_public_with_its_assets() {
    let workflow = workflow("release.yml");

    // release-plz drafts it; every build uploads to it.
    let config: toml::Table =
        fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("release-plz.toml"))
            .unwrap()
            .parse()
            .unwrap();
    assert_eq!(
        config["workspace"]["git_release_draft"].as_bool(),
        Some(true)
    );
    let build = build_job(&workflow);
    for entry in build["strategy"]["matrix"]["include"].as_vec().unwrap() {
        let entry = with_values(entry, &[("needs.tag.outputs.rc", "false")]);
        let uploads: Vec<String> = commands(build, &entry)
            .into_iter()
            .filter(|command| command.starts_with("gh release upload "))
            .collect();
        assert!(!uploads.is_empty(), "{entry:?}: uploads");
        for upload in uploads {
            assert!(
                upload.starts_with(&format!("gh release upload {TAG} ")),
                "{upload}"
            );
        }
    }

    // Public, as latest, once every build passed.
    assert_eq!(needs(&workflow["jobs"]["publish"]), ["tag", "build"]);
    assert_eq!(
        published_calls(&workflow, "v0.1.1", "true"),
        "release edit v0.1.1 --draft=false --latest=true\n"
    );
}

#[test]
fn failed_build_leaves_release_draft() {
    let workflow = workflow("release.yml");
    let build = build_job(&workflow);
    assert!(build["continue-on-error"].is_badvalue());
    for step in build["steps"].as_vec().unwrap() {
        assert!(step["continue-on-error"].is_badvalue(), "{step:?}");
    }
    // One failed target stops the others, and the publish never runs.
    assert_ne!(build["strategy"]["fail-fast"].as_bool(), Some(false));
    assert!(needs(&workflow["jobs"]["publish"]).contains(&"build"));
}

/// The ids of the release job's release-plz steps that run when the secrets
/// step writes `cargo` as `cargo`.
fn publishing<'a>(release: &'a Yaml, cargo: &str) -> Vec<&'a str> {
    steps(
        release,
        &with_values(&Yaml::Null, &[("steps.secrets.outputs.cargo", cargo)]),
    )
    .into_iter()
    .filter(|step| {
        step["uses"]
            .as_str()
            .is_some_and(|uses| uses.starts_with("release-plz/action@"))
    })
    .map(|step| step["id"].as_str().unwrap())
    .collect()
}

/// The publish job's step that makes the release public.
fn publish_step(workflow: &Yaml) -> &Yaml {
    workflow["jobs"]["publish"]["steps"]
        .as_vec()
        .unwrap()
        .iter()
        .find(|step| {
            step["run"]
                .as_str()
                .is_some_and(|run| run.starts_with("gh release edit "))
        })
        .expect("the publish step")
}

/// The gh calls of the [`publish_step`] run with `TAG` and `LATEST`.
fn published_calls(workflow: &Yaml, tag: &str, latest: &str) -> String {
    let scratch = TempDir::new().unwrap();
    let (bin, log) = gh_stand_in(scratch.path());
    let path = format!("{}:/usr/bin:/bin", bin.display());
    let ran = run_step(
        publish_step(workflow)["run"].as_str().unwrap(),
        scratch.path(),
        &[("PATH", &path), ("TAG", tag), ("LATEST", latest)],
    );
    assert!(ran.status.success(), "{ran:?}");
    fs::read_to_string(log).unwrap()
}

#[test]
#[ignore = "runs release-plz against crates.io and a release build"]
fn rc_pipeline_end_to_end() {
    let repo = CrateRepo::new("0.1.0");
    repo.tag("v0.1.0");
    let set = run_step("scripts/crate-version.sh 0.1.1", repo.path(), &[]);
    assert!(set.status.success(), "{set:?}");
    repo.git(&["commit", "-q", "-am", "feat: release automation"]);

    // The tag job: release-plz names the RC, and the tag and draft follow.
    let path = std::env::var("PATH").unwrap();
    assert_eq!(
        named_tag(&repo, &[("PATH", &path)]),
        "tag=v0.1.1-rc.1\nrc=true\n"
    );
    assert_eq!(
        drafted_calls(&repo, "v0.1.1-rc.1", &[]),
        "api repos/jeffujioka/senna/git/refs -f ref=refs/tags/v0.1.1-rc.1 -f sha=0123abc\n\
         release view v0.1.1-rc.1\n\
         release create v0.1.1-rc.1 --verify-tag --draft --prerelease --generate-notes\n"
    );

    // The build job for the host's entry, then the publish job: public,
    // never the latest release.
    let build = host_build(&repo, "v0.1.1-rc.1", "true");
    assert_eq!(
        build.published("false"),
        format!(
            "release upload v0.1.1-rc.1 {archive} {archive}.sha256 --clobber\n\
             release edit v0.1.1-rc.1 --draft=false --latest=false\n",
            archive = build.archive
        )
    );
}

#[test]
#[ignore = "runs release-plz against crates.io and a release build"]
fn stable_pipeline_end_to_end() {
    let repo = CrateRepo::new("0.1.0");
    repo.tag("v0.1.0");
    let set = run_step("scripts/crate-version.sh 0.1.1", repo.path(), &[]);
    assert!(set.status.success(), "{set:?}");
    repo.git(&["commit", "-q", "-am", "feat: release automation"]);

    // The release PR's change, merged.
    let changelog = repo.release_pr(None);
    assert!(
        changelog.lines().any(|line| line.starts_with("## [0.1.1]")),
        "the release PR's section: {changelog}"
    );
    repo.git(&["add", "-A"]);
    repo.git(&["commit", "-q", "-m", "chore: release v0.1.1"]);

    // The release job names what release-plz released; the tag job builds it.
    let workflow = workflow("release.yml");
    let released = r#"[{"package_name":"senna","prs":[],"tag":"v0.1.1","version":"0.1.1"}]"#;
    assert_eq!(stable_tag(&repo, released, "HEAD"), "tag=v0.1.1\n");
    assert_eq!(
        named_tag(&repo, &[("STABLE", "v0.1.1")]),
        "tag=v0.1.1\nrc=false\n"
    );

    // The build job for the host's entry, then the publish job: public, as
    // the latest release.
    let build = host_build(&repo, "v0.1.1", "false");
    let archive = &build.archive;
    assert_eq!(
        build.published("true"),
        format!(
            "release upload v0.1.1 {archive} {archive}.sha256 --clobber\n\
             release edit v0.1.1 --draft=false --latest=true\n"
        )
    );

    // The homebrew job's commit, with the host archive's real checksum and
    // the other archives' stand-ins, in a local tap.
    let temp = build.scratch.path();
    let sums = tap_inputs(&build.clone, temp, "v0.1.1");
    let checksum = format!("{archive}.sha256");
    fs::copy(build.clone.join(&checksum), sums.join(&checksum)).unwrap();
    commit_formula(
        step_named(tap_job(&workflow), "Commit the formula to the tap")["run"]
            .as_str()
            .unwrap(),
        &build.clone,
        temp,
        "v0.1.1",
    );
    assert_eq!(
        tap_git(&build.clone, &["-C", "homebrew-tap", "log", "--format=%s"]),
        "senna 0.1.1\ntap\n"
    );
    let formula = fs::read_to_string(build.clone.join("homebrew-tap/Formula/senna.rb")).unwrap();
    let sum = fs::read_to_string(build.clone.join(&checksum)).unwrap();
    let sum = sum.split_whitespace().next().unwrap();
    assert!(
        formula.contains(&format!(
            "url \"https://github.com/jeffujioka/senna/releases/download/v0.1.1/{archive}\"\n      \
             sha256 \"{sum}\"\n"
        )),
        "{formula}"
    );
    assert!(
        !formula
            .lines()
            .any(|line| line.trim_start().starts_with("version ")),
        "{formula}"
    );
}

#[test]
#[ignore = "runs a release build and cargo-deb 3.8.0"]
fn install_from_release_assets_end_to_end() {
    // The host's archive and its checksum, as the build job uploads them.
    let repo = CrateRepo::new("0.1.1");
    let build = host_build(&repo, "v0.1.1", "false");
    let host = host_target();
    let install = readme_install_section();
    let block = install
        .split("```sh\n")
        .skip(1)
        .filter_map(|part| part.split_once("```").map(|(block, _)| block))
        .find(|block| block.contains("tar -xzf"))
        .expect("an sh block that unpacks the archive")
        .replace("<tag>", "v0.1.1")
        .replace("<target>", &host);
    let install_in = |dir: &Path, home: &Path| {
        Command::new("sh")
            .args(["-e", "-c", &block])
            .current_dir(dir)
            .env("HOME", home)
            .output()
            .unwrap()
    };

    // The README's steps, in the folder holding both files.
    let home = TempDir::new().unwrap();
    let installed = install_in(&build.clone, home.path());
    assert!(installed.status.success(), "{block}: {installed:?}");
    let version = Command::new(home.path().join(".local/bin/senna"))
        .arg("--version")
        .output()
        .unwrap();
    assert!(version.status.success(), "{version:?}");
    assert_eq!(String::from_utf8(version.stdout).unwrap(), "senna 0.1.1\n");

    // An archive with one byte changed is never unpacked.
    let archive = &build.archive;
    let checksum = format!("{archive}.sha256");
    let tampered = TempDir::new().unwrap();
    fs::copy(build.clone.join(&checksum), tampered.path().join(&checksum)).unwrap();
    let mut bytes = fs::read(build.clone.join(archive)).unwrap();
    let last = bytes.len() - 1;
    bytes[last] ^= 1;
    fs::write(tampered.path().join(archive), bytes).unwrap();
    let home = TempDir::new().unwrap();
    let refused = install_in(tampered.path(), home.path());
    assert!(!refused.status.success(), "{block}: {refused:?}");
    assert!(!tampered.path().join("senna").exists(), "{refused:?}");
    assert!(
        !home.path().join(".local/bin/senna").exists(),
        "{refused:?}"
    );

    // The RC's .deb passes the build's check and its checksum, carrying the
    // Debian pre-release version and the glibc dependency.
    let (dir, deb) = built_deb("v0.1.2-rc.1", true);
    let name = deb.file_name().unwrap().to_str().unwrap();
    let checked = deb_check(dir.path(), name);
    assert!(checked.status.success(), "the check failed: {checked:?}");
    let workflow = workflow("release.yml");
    let summing = build_job(&workflow)["steps"]
        .as_vec()
        .unwrap()
        .iter()
        .find_map(|step| {
            step["run"]
                .as_str()
                .filter(|run| run.starts_with("shasum -a 256 \"$DEB\""))
        })
        .expect("the .deb's checksum step");
    let summed = run_step(summing, dir.path(), &[("DEB", name)]);
    assert!(summed.status.success(), "{summed:?}");
    let verified = run_step(
        "shasum -a 256 -c \"$DEB.sha256\"",
        dir.path(),
        &[("DEB", name)],
    );
    assert!(verified.status.success(), "{verified:?}");
    assert_eq!(deb_field(&deb, "Version"), "0.1.2~rc.1");
    assert_eq!(deb_field(&deb, "Depends"), format!("libc6 (>= {GLIBC})"));
}

/// The build job's `run` steps for the host's entry, but its tests and
/// installs, run on a fresh clone of a [`CrateRepo`]'s HEAD.
struct HostBuild {
    /// Holds the clone and the [`gh_stand_in`].
    scratch: TempDir,
    /// The clone, the build's workspace, with the archive beside its
    /// `.sha256`.
    clone: PathBuf,
    /// The PATH with the gh stand-in first.
    path: String,
    /// The gh stand-in's log.
    log: PathBuf,
    tag: String,
    /// The name of the host's archive.
    archive: String,
}

impl HostBuild {
    /// The gh calls so far once the publish job's step has run with `LATEST`.
    fn published(&self, latest: &str) -> String {
        let workflow = workflow("release.yml");
        let ran = run_step(
            publish_step(&workflow)["run"].as_str().unwrap(),
            self.scratch.path(),
            &[("PATH", &self.path), ("TAG", &self.tag), ("LATEST", latest)],
        );
        assert!(ran.status.success(), "{ran:?}");
        fs::read_to_string(&self.log).unwrap()
    }
}

/// The [`HostBuild`] of `repo`'s HEAD under `tag`, the tag job's `rc` as
/// `rc`. The set step runs only for an RC, the tag check always; the archive
/// passes its checksum, its `senna --version` names `tag`'s version, and the
/// archive and its checksum are uploaded to `tag`.
fn host_build(repo: &CrateRepo, tag: &str, rc: &str) -> HostBuild {
    let scratch = TempDir::new().unwrap();
    let clone = scratch.path().join("senna");
    repo.git(&["clone", "-q", ".", clone.to_str().unwrap()]);
    let (bin, log) = gh_stand_in(scratch.path());
    let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());
    let env = [
        ("PATH", path.as_str()),
        ("TAG", tag),
        ("GITHUB_WORKSPACE", clone.to_str().unwrap()),
        ("CARGO_TARGET_DIR", "target"),
    ];
    let workflow = workflow("release.yml");
    let build = build_job(&workflow);
    let host = host_target();
    let entry = build["strategy"]["matrix"]["include"]
        .as_vec()
        .unwrap()
        .iter()
        .find(|entry| entry["target"].as_str() == Some(host.as_str()))
        .unwrap_or_else(|| panic!("a build entry for the host {host}"));
    let entry = with_values(entry, &[("needs.tag.outputs.rc", rc)]);
    let mut named = Vec::new();
    for step in steps(build, &entry) {
        let Some(run) = step["run"].as_str() else {
            continue;
        };
        let run = with_matrix(run, &entry);
        if run.starts_with("cargo test --locked") || run.starts_with("cargo install") {
            continue;
        }
        let ran = run_step(&run, &clone, &env);
        assert!(ran.status.success(), "{run}: {ran:?}");
        named.extend(step["name"].as_str());
    }
    assert_eq!(named.contains(&RC_SET), rc == "true", "{named:?}");
    assert!(named.contains(&TAG_CHECK), "{named:?}");

    let archive = format!("senna-{tag}-{host}.tar.gz");
    let checked = run_step(&format!("shasum -a 256 -c {archive}.sha256"), &clone, &[]);
    assert!(checked.status.success(), "{checked:?}");
    let unpacked = scratch.path().join("unpacked");
    fs::create_dir(&unpacked).unwrap();
    let untar = run_step(
        &format!(
            "tar -xzf {} -C {}",
            clone.join(&archive).display(),
            unpacked.display()
        ),
        scratch.path(),
        &[],
    );
    assert!(untar.status.success(), "{untar:?}");
    let version = Command::new(unpacked.join("senna"))
        .arg("--version")
        .output()
        .unwrap();
    assert!(version.status.success(), "{version:?}");
    assert_eq!(
        String::from_utf8(version.stdout).unwrap(),
        format!("senna {}\n", tag.strip_prefix('v').unwrap())
    );
    assert_eq!(
        fs::read_to_string(&log).unwrap(),
        format!("release upload {tag} {archive} {archive}.sha256 --clobber\n")
    );
    let cloned = Command::new("git")
        .args(["rev-parse", "HEAD"])
        .current_dir(&clone)
        .output()
        .unwrap();
    assert_eq!(
        String::from_utf8(cloned.stdout).unwrap(),
        repo.git(&["rev-parse", "HEAD"])
    );
    HostBuild {
        scratch,
        clone,
        path,
        log,
        tag: tag.to_owned(),
        archive,
    }
}

/// What the tag job's naming step writes to `GITHUB_OUTPUT` in `repo`, with
/// no release-plz on its PATH unless `env` adds one.
fn named_tag(repo: &CrateRepo, env: &[(&str, &str)]) -> String {
    let workflow = workflow("release.yml");
    let mut all = GIT_ENV.to_vec();
    all.push(("PATH", "/usr/bin:/bin"));
    all.extend_from_slice(env);
    step_outputs(
        step_named(&workflow["jobs"]["tag"], NAMING),
        repo.path(),
        &all,
    )
    .0
}

/// What the `run` of `step` writes to `GITHUB_OUTPUT` and to its stdout, run
/// in `dir` with `env` added; the step must pass.
fn step_outputs(step: &Yaml, dir: &Path, env: &[(&str, &str)]) -> (String, String) {
    let scratch = TempDir::new().unwrap();
    let outputs = scratch.path().join("outputs");
    let mut all = vec![("GITHUB_OUTPUT", outputs.to_str().unwrap())];
    all.extend_from_slice(env);
    let ran = run_step(step["run"].as_str().unwrap(), dir, &all);
    assert!(ran.status.success(), "the step failed: {ran:?}");
    (
        fs::read_to_string(outputs).unwrap(),
        String::from_utf8(ran.stdout).unwrap(),
    )
}

/// The gh calls of the tag job's draft step in `repo` for `tag`, on the
/// pushed commit 0123abc, with `env` added.
fn drafted_calls(repo: &CrateRepo, tag: &str, env: &[(&str, &str)]) -> String {
    let workflow = workflow("release.yml");
    let (bin, log) = gh_stand_in(repo.worktrees.path());
    let path = format!("{}:/usr/bin:/bin", bin.display());
    let mut all = GIT_ENV.to_vec();
    all.extend([
        ("PATH", path.as_str()),
        ("TAG", tag),
        ("GITHUB_SHA", "0123abc"),
        ("GH_REPO", "jeffujioka/senna"),
    ]);
    all.extend_from_slice(env);
    let drafted = run_step(
        step_named(&workflow["jobs"]["tag"], DRAFTING)["run"]
            .as_str()
            .unwrap(),
        repo.path(),
        &all,
    );
    assert!(
        drafted.status.success(),
        "the draft step failed: {drafted:?}"
    );
    fs::read_to_string(log).unwrap()
}

/// A `bin` folder in `dir` whose `gh` appends its arguments, one call per
/// line, to the returned log file. `gh release view` exits 1 unless
/// `GH_RELEASE_EXISTS` is set; every other call exits 0.
fn gh_stand_in(dir: &Path) -> (PathBuf, PathBuf) {
    let bin = dir.join("bin");
    let log = dir.join("gh.log");
    fs::create_dir_all(&bin).unwrap();
    let gh = bin.join("gh");
    fs::write(
        &gh,
        format!(
            "#!/bin/sh\n\
             echo \"$*\" >> '{}'\n\
             if [ \"$1 $2\" = 'release view' ] && [ -z \"${{GH_RELEASE_EXISTS:-}}\" ]; then\n\
             \x20 exit 1\n\
             fi\n",
            log.display()
        ),
    )
    .unwrap();
    fs::set_permissions(&gh, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    (bin, log)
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

    /// The `CHANGELOG.md` of the release PR that release-plz opens on HEAD,
    /// compared with the `released` crate when given, else with crates.io:
    /// its change made in the work tree.
    fn release_pr(&self, released: Option<&Path>) -> String {
        let mut command = Command::new("release-plz");
        command.arg("update");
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
            "release-plz update failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        fs::read_to_string(self.path().join("CHANGELOG.md")).unwrap()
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
            &format!("the check of the glibc {GLIBC} binary"),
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
            .env("TAG", "v0.1.0")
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
#[ignore = "runs cargo-deb 3.8.0"]
fn deb_declares_glibc_2_17() {
    let depends = format!("libc6 (>= {GLIBC})");
    let manifest: toml::Table =
        fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml"))
            .unwrap()
            .parse()
            .unwrap();
    assert_eq!(
        manifest["package"]["metadata"]["deb"]
            .get("depends")
            .and_then(|depends| depends.as_str()),
        Some(depends.as_str()),
        "the .deb depends on the glibc the binary is built against"
    );

    // The glibc the binary is built and checked against.
    let workflow = workflow("release.yml");
    let build = build_job(&workflow);
    for entry in build["strategy"]["matrix"]["include"].as_vec().unwrap() {
        let target = entry["target"].as_str().unwrap();
        if !LINUX_TARGETS.contains(&target) {
            continue;
        }
        let steps = commands(build, entry);
        assert!(
            steps.iter().any(|step| step.starts_with("cargo zigbuild ")
                && step.ends_with(&format!(" --target {target}.{GLIBC}"))),
            "{target}: built against glibc {GLIBC} in {steps:#?}"
        );
        assert!(
            steps.iter().any(
                |step| step.contains("objdump -T") && step.contains(&format!("GLIBC_{GLIBC}"))
            ),
            "{target}: checked against GLIBC_{GLIBC} in {steps:#?}"
        );
    }

    let (dir, deb) = built_deb("v0.1.1", false);
    assert_eq!(
        deb.file_name().and_then(|name| name.to_str()),
        Some("senna_0.1.1_amd64.deb")
    );
    assert_eq!(deb_field(&deb, "Depends"), depends);
    let checked = deb_check(dir.path(), "senna_0.1.1_amd64.deb");
    assert!(checked.status.success(), "the check failed: {checked:?}");
}

#[test]
fn newer_glibc_dependency_stops_the_release() {
    // The check stands between the .deb and everything that ships it.
    let workflow = workflow("release.yml");
    let build = build_job(&workflow);
    for entry in build["strategy"]["matrix"]["include"].as_vec().unwrap() {
        let target = entry["target"].as_str().unwrap();
        if !LINUX_TARGETS.contains(&target) {
            continue;
        }
        let configs = steps(build, entry);
        let position = |wanted: &dyn Fn(&Yaml) -> bool, what: &str| {
            configs
                .iter()
                .position(|config| wanted(config))
                .unwrap_or_else(|| panic!("{target}: {what} in {configs:#?}"))
        };
        let run = |config: &Yaml| config["run"].as_str().unwrap_or_default().to_owned();
        let packed = position(&|config| run(config).starts_with("cargo deb "), "cargo deb");
        let checked = position(
            &|config| config["name"].as_str() == Some(DEB_CHECK),
            "the .deb's check",
        );
        let summed = position(
            &|config| run(config).starts_with("shasum -a 256 \"$DEB\""),
            "the .deb's checksum",
        );
        let attested = position(
            &|config| config["with"]["subject-path"].as_str() == Some("${{ env.DEB }}"),
            "the .deb's attestation",
        );
        let uploaded = position(
            &|config| run(config).starts_with("gh release upload") && run(config).contains("$DEB"),
            "the .deb's upload",
        );
        assert!(
            packed < checked && checked < summed && checked < attested && checked < uploaded,
            "{target}: the .deb is checked after cargo deb, before it ships"
        );
    }

    let dir = TempDir::new().unwrap();
    hand_made_deb(dir.path(), "newer.deb", "libc6 (>= 2.34)");
    let checked = deb_check(dir.path(), "newer.deb");
    assert!(!checked.status.success(), "the check passed: {checked:?}");
    assert!(
        String::from_utf8_lossy(&checked.stdout)
            .contains("::error::newer.deb depends on libc6 (>= 2.34), not libc6 (>= 2.17)"),
        "{checked:?}"
    );

    hand_made_deb(dir.path(), "pinned.deb", "libc6 (>= 2.17)");
    let checked = deb_check(dir.path(), "pinned.deb");
    assert!(checked.status.success(), "the check failed: {checked:?}");
}

#[test]
fn a_deb_with_another_dependency_stops_the_release() {
    let dir = TempDir::new().unwrap();
    hand_made_deb(dir.path(), "other.deb", "libc6 (>= 2.17), libgcc-s1");
    let checked = deb_check(dir.path(), "other.deb");
    assert!(!checked.status.success(), "the check passed: {checked:?}");
    assert!(
        String::from_utf8_lossy(&checked.stdout).contains(
            "::error::other.deb depends on libc6 (>= 2.17), libgcc-s1, not libc6 (>= 2.17)"
        ),
        "{checked:?}"
    );
}

#[test]
#[ignore = "runs cargo-deb 3.8.0"]
fn rc_deb_carries_debian_prerelease_version() {
    let (_dir, deb) = built_deb("v0.1.2-rc.1", true);
    assert_eq!(
        deb.file_name().and_then(|name| name.to_str()),
        Some("senna_0.1.2-rc.1_amd64.deb")
    );
    assert_eq!(deb_field(&deb, "Version"), "0.1.2~rc.1");
}

/// The `.deb` the x86_64-unknown-linux-gnu build makes for `tag`, an RC when
/// `rc`, and the temporary copy of the crate it is made in: the entry's set
/// step (when `rc`), naming step and `cargo deb` step run on a placeholder
/// binary, with a `strip` and an `objcopy` that do nothing.
fn built_deb(tag: &str, rc: bool) -> (TempDir, PathBuf) {
    const TARGET: &str = "x86_64-unknown-linux-gnu";
    let dir = TempDir::new().unwrap();
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    for entry in [
        "src",
        "Cargo.toml",
        "Cargo.lock",
        "README.md",
        "LICENSE",
        "scripts",
    ] {
        copy_tree(&root.join(entry), &dir.path().join(entry));
    }
    fs::create_dir(dir.path().join(".cargo")).unwrap();
    fs::write(
        dir.path().join(".cargo/config.toml"),
        format!(
            "[target.{TARGET}]\nstrip = {{ path = \"true\" }}\nobjcopy = {{ path = \"true\" }}\n"
        ),
    )
    .unwrap();
    let release = dir.path().join("target").join(TARGET).join("release");
    fs::create_dir_all(&release).unwrap();
    fs::write(release.join("senna"), "a placeholder binary\n").unwrap();

    let workflow = workflow("release.yml");
    let build = build_job(&workflow);
    let entry = build["strategy"]["matrix"]["include"]
        .as_vec()
        .unwrap()
        .iter()
        .find(|entry| entry["target"].as_str() == Some(TARGET))
        .unwrap_or_else(|| panic!("a build entry for {TARGET}"));
    let entry = with_values(
        entry,
        &[("needs.tag.outputs.rc", if rc { "true" } else { "false" })],
    );
    let github_env = dir.path().join("github-env");
    let workspace = dir.path().to_str().unwrap();
    let mut ran = 0;
    for step in steps(build, &entry) {
        let Some(run) = step["run"].as_str() else {
            continue;
        };
        let run = with_matrix(run, &entry);
        if step["name"].as_str() != Some(RC_SET)
            && !run.contains("DEB=")
            && !run.starts_with("cargo deb ")
        {
            continue;
        }
        // GITHUB_ENV's lines reach the steps after the one that wrote them.
        let written = fs::read_to_string(&github_env).unwrap_or_default();
        let mut env = vec![
            ("TAG", tag),
            ("GITHUB_ENV", github_env.to_str().unwrap()),
            ("GITHUB_WORKSPACE", workspace),
            ("CARGO_TARGET_DIR", "target"),
        ];
        env.extend(written.lines().filter_map(|line| line.split_once('=')));
        let output = run_step(&run, dir.path(), &env);
        assert!(output.status.success(), "{run}: {output:?}");
        ran += 1;
    }
    assert_eq!(
        ran,
        if rc { 3 } else { 2 },
        "the set, naming and cargo deb steps"
    );
    let written = fs::read_to_string(&github_env).unwrap();
    let deb = written
        .lines()
        .find_map(|line| line.strip_prefix("DEB="))
        .expect("the .deb's name");
    let deb = dir.path().join(deb);
    assert!(deb.is_file(), "{} is made", deb.display());
    (dir, deb)
}

/// The `field` of the `control` file that `ar x` and `tar -xf` take out of
/// `deb`'s `control.tar.*`.
fn deb_field(deb: &Path, field: &str) -> String {
    let dir = TempDir::new().unwrap();
    let unpacked = run_step(
        "ar x \"$DEB\" && tar -xf control.tar.*",
        dir.path(),
        &[("DEB", deb.to_str().unwrap())],
    );
    assert!(unpacked.status.success(), "{unpacked:?}");
    let control = fs::read_to_string(dir.path().join("control")).unwrap();
    control
        .lines()
        .find_map(|line| line.strip_prefix(field)?.strip_prefix(": "))
        .unwrap_or_else(|| panic!("a {field} field in {control}"))
        .to_owned()
}

/// A `.deb` `name` in `dir` made by hand with `ar rc`: senna 0.1.1, depending
/// on `depends`, with no files. `S` leaves out the symbol table that macOS's
/// ar would make in place of the members.
fn hand_made_deb(dir: &Path, name: &str, depends: &str) {
    let parts = TempDir::new().unwrap();
    fs::write(parts.path().join("debian-binary"), "2.0\n").unwrap();
    fs::write(
        parts.path().join("control"),
        format!("Package: senna\nVersion: 0.1.1\nDepends: {depends}\n"),
    )
    .unwrap();
    let made = run_step(
        "tar -czf control.tar.gz ./control \
         && tar -czf data.tar.gz -T /dev/null \
         && ar rcS \"$DEB\" debian-binary control.tar.gz data.tar.gz",
        parts.path(),
        &[("DEB", dir.join(name).to_str().unwrap())],
    );
    assert!(made.status.success(), "{made:?}");
}

/// The build's `.deb` check, run on the `.deb` `name` in `dir` as the build
/// runs it on its own.
fn deb_check(dir: &Path, name: &str) -> Output {
    let workflow = workflow("release.yml");
    let check = step_named(build_job(&workflow), DEB_CHECK)["run"]
        .as_str()
        .unwrap();
    run_step(
        check,
        dir,
        &[("DEB", name), ("GITHUB_WORKSPACE", dir.to_str().unwrap())],
    )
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
    // Homebrew reads the version from the archive URLs.
    assert!(
        !lines.iter().any(|line| line.starts_with("version")),
        "no version line: {formula}"
    );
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
fn stable_release_updates_the_tap() {
    let workflow = workflow("release.yml");
    let homebrew = tap_job(&workflow);
    let configs = steps(homebrew, &Yaml::Null);
    let steps = commands(homebrew, &Yaml::Null);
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

    // The App's token for the tap alone, minted before anything reads it.
    let token = configs[0];
    assert_eq!(token["id"].as_str(), Some("token"));
    assert_eq!(
        token["uses"].as_str(),
        Some("actions/create-github-app-token@v2")
    );
    let with = &token["with"];
    assert_eq!(with["app-id"].as_str(), Some("${{ secrets.APP_ID }}"));
    assert_eq!(
        with["private-key"].as_str(),
        Some("${{ secrets.APP_PRIVATE_KEY }}")
    );
    assert_eq!(with["owner"].as_str(), Some("jeffujioka"));
    assert_eq!(with["repositories"].as_str(), Some("homebrew-tap"));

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
        Some("${{ steps.token.outputs.token }}"),
        "the tap checked out with the App's token"
    );
    let committed = step(
        &|_, step| step.contains(&format!("scripts/homebrew-formula.sh {TAG} ")),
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
    assert_eq!(
        configs[pushed]["env"]["TAP_TOKEN"].as_str(),
        Some("${{ steps.token.outputs.token }}"),
        "pushed with the App's token"
    );
    assert!(
        senna < committed && downloaded < committed && tap < committed && committed < pushed,
        "the formula is rendered into the tap from the checksums, then pushed"
    );

    // The commit step, run in a workspace of senna's script, the checksums
    // and a checked-out tap.
    let workspace = TempDir::new().unwrap();
    let root = workspace.path();
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    std::os::unix::fs::symlink(manifest_dir.join("scripts"), root.join("scripts")).unwrap();
    let sums = tap_inputs(root, root, "v1.2.3");
    let commit = || commit_formula(&steps[committed], root, root, "v1.2.3");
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
    let log = || {
        tap_git(
            root,
            &["-C", "homebrew-tap", "log", "--format=%an <%ae> %s"],
        )
    };
    assert_eq!(
        log(),
        "github-actions[bot] <41898282+github-actions[bot]@users.noreply.github.com> \
         senna 1.2.3\ntap <tap@example.com> tap\n",
        "one commit of the formula by the actions bot"
    );
    assert_eq!(
        tap_git(root, &["-C", "homebrew-tap", "status", "--porcelain"]),
        "",
        "nothing left uncommitted"
    );
    // A re-run finds the formula unchanged and commits nothing.
    let before = log();
    commit();
    assert_eq!(log(), before, "no commit of an unchanged formula");
}

/// `<temp>/sums` holding a stand-in checksum for each of `tag`'s archives,
/// returned, and a tap `homebrew-tap` in `workspace` with one commit `tap`.
fn tap_inputs(workspace: &Path, temp: &Path, tag: &str) -> PathBuf {
    let sums = temp.join("sums");
    fs::create_dir(&sums).unwrap();
    for target in RELEASE_TARGETS {
        let archive = format!("senna-{tag}-{target}.tar.gz");
        fs::write(
            sums.join(format!("{archive}.sha256")),
            format!("{}  {archive}\n", "a".repeat(64)),
        )
        .unwrap();
    }
    tap_git(workspace, &["init", "-q", "homebrew-tap"]);
    tap_git(
        workspace,
        &[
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
        ],
    );
    sums
}

/// The tap job's commit `step` run in `workspace` for `tag`, with
/// `RUNNER_TEMP` at `temp`; the step must pass.
fn commit_formula(step: &str, workspace: &Path, temp: &Path, tag: &str) {
    let ran = run_step(
        step,
        workspace,
        &[
            ("TAG", tag),
            ("RUNNER_TEMP", temp.to_str().unwrap()),
            ("GIT_CONFIG_GLOBAL", "/dev/null"),
            ("GIT_CONFIG_NOSYSTEM", "1"),
        ],
    );
    assert!(
        ran.status.success(),
        "the commit step failed: {}",
        String::from_utf8_lossy(&ran.stderr)
    );
}

/// git's stdout for `args` in `dir`, with no developer config; it must
/// succeed.
fn tap_git(dir: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .args(args)
        .current_dir(dir)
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
}

#[test]
fn unset_app_credentials_skip_the_tap_update() {
    let workflow = workflow("release.yml");
    let homebrew = tap_job(&workflow);
    assert_eq!(needs(homebrew), ["release", "tag", "publish"]);
    assert_eq!(
        homebrew["if"].as_str(),
        Some("needs.tag.outputs.rc == 'false' && needs.release.outputs.app == 'true'"),
        "a stable release with the App's secrets set alone"
    );
    assert!(
        homebrew["continue-on-error"].is_badvalue(),
        "a failed update fails the run"
    );
    for (index, step) in homebrew["steps"].as_vec().unwrap().iter().enumerate() {
        assert!(
            step["if"].is_badvalue() && step["continue-on-error"].is_badvalue(),
            "step {index} runs, and must pass, whenever the job does: {step:?}"
        );
    }

    // The release job names the App unset in a notice, and passes.
    let release = &workflow["jobs"]["release"];
    assert_eq!(
        release["outputs"]["app"].as_str(),
        Some("${{ steps.secrets.outputs.app }}")
    );
    let scratch = TempDir::new().unwrap();
    let (outputs, stdout) = step_outputs(
        step_with_id(release, "secrets"),
        scratch.path(),
        &[("CARGO_SET", "true"), ("APP_SET", "false")],
    );
    assert_eq!(outputs, "cargo=true\napp=false\n");
    assert!(
        stdout.starts_with("::notice::")
            && stdout.contains("APP_ID")
            && stdout.contains("APP_PRIVATE_KEY")
            && stdout.contains("Homebrew tap"),
        "a notice of the skipped update: {stdout:?}"
    );
}

#[test]
fn secrets_reach_only_their_steps() {
    const APP_SET: &str = "${{ secrets.APP_ID != '' && secrets.APP_PRIVATE_KEY != '' }}";
    const CARGO_SET: &str = "${{ secrets.CARGO_REGISTRY_TOKEN != '' }}";
    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join(".github/workflows");
    for entry in fs::read_dir(folder).unwrap() {
        let entry = entry.unwrap();
        let file = entry.file_name().into_string().unwrap();
        let text = fs::read_to_string(entry.path()).unwrap();
        assert!(!text.contains("HOMEBREW_TAP_TOKEN"), "{file}");
        let workflow = workflow(&file);
        // The secrets each step's env and with may read.
        let mut reached = 0;
        for (job, config) in workflow["jobs"].as_hash().unwrap() {
            for (index, step) in config["steps"].as_vec().unwrap().iter().enumerate() {
                let at = format!("{file} {job:?} step {index}");
                assert!(
                    step["run"]
                        .as_str()
                        .is_none_or(|run| secret_reads(run) == 0),
                    "{at}: no secret in a script"
                );
                let id = step["id"].as_str();
                let mints = step["uses"]
                    .as_str()
                    .is_some_and(|uses| uses.starts_with("actions/create-github-app-token@"));
                for key in ["env", "with"] {
                    for (name, value) in step[key].as_hash().into_iter().flatten() {
                        let (name, value) = (name.as_str().unwrap(), value.as_str().unwrap_or(""));
                        if secret_reads(value) == 0 {
                            continue;
                        }
                        let reaches = match (id, key, name, value) {
                            (Some("secrets"), "env", "APP_SET", APP_SET)
                            | (Some("secrets"), "env", "CARGO_SET", CARGO_SET)
                            | (
                                Some("registry"),
                                "env",
                                "CARGO_REGISTRY_TOKEN",
                                "${{ secrets.CARGO_REGISTRY_TOKEN }}",
                            ) => true,
                            (_, "with", "app-id", "${{ secrets.APP_ID }}")
                            | (_, "with", "private-key", "${{ secrets.APP_PRIVATE_KEY }}") => mints,
                            _ => false,
                        };
                        assert!(reaches, "{at}: {key}.{name} = {value}");
                        reached += secret_reads(value);
                    }
                }
            }
        }
        // No other secret anywhere: not in a workflow's or a job's env, an
        // `if` or a script. Comments are not part of the parsed workflow.
        assert_eq!(
            workflow_secret_reads(&workflow),
            reached,
            "{file}: a secret elsewhere"
        );
    }
}

/// How many secrets `text` reads: each `secrets.` that is not the end of a
/// longer name, such as `steps.secrets.outputs`.
fn secret_reads(text: &str) -> usize {
    text.match_indices("secrets.")
        .filter(|(at, _)| {
            !text[..*at].ends_with(|c: char| c == '.' || c == '_' || c.is_ascii_alphanumeric())
        })
        .count()
}

/// How many secrets the keys and values of `yaml`, and of everything in it,
/// read.
fn workflow_secret_reads(yaml: &Yaml) -> usize {
    match yaml {
        Yaml::String(text) => secret_reads(text),
        Yaml::Array(items) => items.iter().map(workflow_secret_reads).sum(),
        Yaml::Hash(hash) => hash
            .iter()
            .map(|(key, value)| workflow_secret_reads(key) + workflow_secret_reads(value))
            .sum(),
        _ => 0,
    }
}

/// The job of `workflow` that needs the one publishing the release.
fn tap_job(workflow: &Yaml) -> &Yaml {
    let jobs = workflow["jobs"].as_hash().unwrap();
    let (publish, _) = jobs
        .iter()
        .find(|(_, job)| {
            job["strategy"].is_badvalue()
                && commands(job, &Yaml::Null)
                    .iter()
                    .any(|run| run.starts_with(&format!("gh release edit {TAG} --draft=false")))
        })
        .expect("a job that publishes the release");
    let publish = publish.as_str().unwrap();
    jobs.values()
        .find(|job| needs(job).contains(&publish))
        .expect("a job after the publish")
}

/// The jobs `job` needs: its `needs`, a name or a list of them.
fn needs(job: &Yaml) -> Vec<&str> {
    match &job["needs"] {
        Yaml::Array(names) => names.iter().map(|name| name.as_str().unwrap()).collect(),
        name => name.as_str().into_iter().collect(),
    }
}

/// `entry`, a matrix entry or [`Yaml::Null`], with `values` added as keys.
fn with_values(entry: &Yaml, values: &[(&str, &str)]) -> Yaml {
    let mut hash = entry.as_hash().cloned().unwrap_or_default();
    for (key, value) in values {
        hash.insert(
            Yaml::String((*key).to_owned()),
            Yaml::String((*value).to_owned()),
        );
    }
    Yaml::Hash(hash)
}

/// The step of `job` named `name`.
fn step_named<'a>(job: &'a Yaml, name: &str) -> &'a Yaml {
    job["steps"]
        .as_vec()
        .unwrap()
        .iter()
        .find(|step| step["name"].as_str() == Some(name))
        .unwrap_or_else(|| panic!("a step {name:?} in {job:?}"))
}

/// The step of `job` whose id is `id`.
fn step_with_id<'a>(job: &'a Yaml, id: &str) -> &'a Yaml {
    job["steps"]
        .as_vec()
        .unwrap()
        .iter()
        .find(|step| step["id"].as_str() == Some(id))
        .unwrap_or_else(|| panic!("a step {id:?} in {job:?}"))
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
/// flags, the value of `<name>` for `<name> == '<value>'` and
/// `<name> != '<value>'`.
fn steps<'a>(job: &'a Yaml, entry: &Yaml) -> Vec<&'a Yaml> {
    job["steps"]
        .as_vec()
        .expect("steps")
        .iter()
        .filter(|step| match step["if"].as_str() {
            None => true,
            Some(condition) => {
                if let Some((name, value)) = condition.split_once(" != ") {
                    entry[name].as_str() != Some(value.trim_matches('\''))
                } else if let Some((name, value)) = condition.split_once(" == ") {
                    entry[name].as_str() == Some(value.trim_matches('\''))
                } else {
                    match condition.strip_prefix('!') {
                        Some(key) => !matrix_flag(entry, key),
                        None => matrix_flag(entry, condition),
                    }
                }
            }
        })
        .collect()
}

/// What the [`steps`] of `job` run for the matrix `entry`, in order: each
/// step's `uses` or `run`, with `entry`'s values for its `${{ matrix.* }}`.
fn commands(job: &Yaml, entry: &Yaml) -> Vec<String> {
    steps(job, entry)
        .into_iter()
        .map(|step| {
            with_matrix(
                step["uses"].as_str().or(step["run"].as_str()).unwrap(),
                entry,
            )
        })
        .collect()
}

/// `command`, trimmed, with the matrix `entry`'s values for its
/// `${{ matrix.* }}`.
fn with_matrix(command: &str, entry: &Yaml) -> String {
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
}

/// The host's target triple: the `host:` line of `rustc -vV`.
fn host_target() -> String {
    let output = Command::new("rustc").arg("-vV").output().unwrap();
    assert!(output.status.success(), "{output:?}");
    String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .find_map(|line| line.strip_prefix("host: "))
        .expect("a host line")
        .to_owned()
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

/// The README's `## Install` section, up to the next `## ` heading.
fn readme_install_section() -> String {
    let readme =
        fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("README.md")).unwrap();
    let (_, install) = readme
        .split_once("\n## Install\n")
        .expect("an Install section");
    install.split("\n## ").next().unwrap().to_string()
}

#[test]
fn readme_lists_every_install_way() {
    let install = readme_install_section();

    for wanted in [
        "brew install jeffujioka/tap/senna",
        "sudo apt install ./senna_<version>_<arch>.deb",
        "https://github.com/jeffujioka/senna/releases",
        "tar -xzf",
        "cargo install",
        "xattr -d com.apple.quarantine ~/.local/bin/senna",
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

#[test]
fn readme_checks_the_archive_before_unpacking() {
    let install = readme_install_section();
    let at = |wanted: &str| {
        install
            .find(wanted)
            .unwrap_or_else(|| panic!("the Install section holds {wanted:?}"))
    };

    let folder = at("in the folder that holds both files");
    let check = at("shasum -a 256 -c senna-<tag>-<target>.tar.gz.sha256");
    let unpack = at("tar -xzf");
    assert!(
        folder < check,
        "the Install section says where to run the checksum before it runs it"
    );
    assert!(
        check < unpack,
        "the Install section checks the archive before unpacking it"
    );
    assert!(
        at("mkdir -p ~/.local/bin") < at("mv senna ~/.local/bin/"),
        "the Install section creates ~/.local/bin before moving senna there"
    );
}
