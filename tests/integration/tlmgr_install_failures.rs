//! What the caller of `Tlmgr::install` sees when an install fails: the cause,
//! the packages, and the stderr of each failed `tlmgr` call, from captured
//! real replies (robustness plan, Phase 2).

use tinytex::test_support::Reply;
use tinytex::{Config, InstallCause, NullObserver, Tlmgr, TlmgrError};

use super::tlmgr_model::{fake, fixture, model};

fn pkgs(names: &[&str]) -> Vec<String> {
    names.iter().map(|s| (*s).to_owned()).collect()
}

fn dist(name: &str) -> tinytex::Distribution {
    super::tlmgr_model::dist(&format!("install-failures-{name}"))
}

#[test]
fn an_install_that_exits_0_but_leaves_the_package_missing_is_a_checksum_mismatch() {
    let d = dist("checksum");
    let m = model(&[], &["fakebad"], &[(0, false), (0, false)]);
    let x = fake(&m);
    m.raw("install", fixture("pathrepo-bad"));
    m.raw("install", fixture("pathrepo-bad"));
    let cfg = Config::default();
    let out = Tlmgr::new(&d, &cfg, &x, &NullObserver)
        .install(&pkgs(&["fakebad"]))
        .unwrap();
    assert_eq!(out.failed, ["fakebad"]);
    assert_eq!(out.problems.len(), 1, "{:?}", out.problems);
    let p = &out.problems[0];
    assert_eq!(p.cause, InstallCause::ChecksumMismatch);
    assert_eq!(p.packages, ["fakebad"]);
    assert_eq!(p.exit_code, Some(0));
    assert!(p.stderr.contains("checksums differ"), "{}", p.stderr);
}

#[test]
fn an_install_that_exits_1_names_the_package_not_in_the_repository() {
    let d = dist("nosuch");
    let m = model(&[], &[], &[(1, false), (1, false)]);
    let x = fake(&m);
    m.raw("install", fixture("install-nosuch"));
    m.raw("install", fixture("install-nosuch"));
    let cfg = Config::default();
    let out = Tlmgr::new(&d, &cfg, &x, &NullObserver)
        .install(&pkgs(&["nosuch_zzz"]))
        .unwrap();
    assert_eq!(out.failed, ["nosuch_zzz"]);
    assert_eq!(out.problems.len(), 1, "{:?}", out.problems);
    let p = &out.problems[0];
    assert_eq!(p.cause, InstallCause::NotInRepository);
    assert_eq!(p.packages, ["nosuch_zzz"]);
    assert_eq!(p.exit_code, Some(1));
    assert!(
        p.stderr.contains("not present in repository"),
        "{}",
        p.stderr
    );
    assert!(
        !p.stderr.contains("is frozen"),
        "the frozen-repository banner is not part of the excerpt: {}",
        p.stderr
    );
}

#[test]
fn an_install_that_exits_2_for_permission_reports_no_write_permission() {
    // The tree here has no `tlpkg` to probe, so the pre-flight skips and
    // tlmgr's own check is the backstop.
    let d = dist("readonly");
    let m = model(&[], &["lipsum"], &[(2, false)]);
    let x = fake(&m);
    m.raw("install", fixture("install-readonly"));
    let cfg = Config::default();
    let out = Tlmgr::new(&d, &cfg, &x, &NullObserver)
        .install(&pkgs(&["lipsum"]))
        .unwrap();
    // Exit 2 is final: no `update --self`, no second install.
    assert_eq!(x.count("tlmgr install"), 1);
    assert_eq!(x.count("tlmgr update"), 0);
    assert_eq!(out.failed, ["lipsum"]);
    assert_eq!(out.problems.len(), 1, "{:?}", out.problems);
    let p = &out.problems[0];
    assert_eq!(p.cause, InstallCause::NoWritePermission);
    assert_eq!(p.packages, ["lipsum"]);
    assert_eq!(p.exit_code, Some(2));
    assert!(p.stderr.contains("don't have permission"), "{}", p.stderr);
}

#[test]
fn an_install_that_exits_2_for_another_reason_is_final_too() {
    let d = dist("exit-2-other");
    let m = model(&[], &["lipsum"], &[(2, false)]);
    let x = fake(&m);
    m.raw(
        "install",
        Reply::code(2).stderr("tlmgr: An error has occurred. See above messages. Exiting.\n"),
    );
    let cfg = Config::default();
    let out = Tlmgr::new(&d, &cfg, &x, &NullObserver)
        .install(&pkgs(&["lipsum"]))
        .unwrap();
    assert_eq!(x.count("tlmgr install"), 1);
    assert_eq!(x.count("tlmgr update"), 0);
    assert_eq!(out.failed, ["lipsum"]);
    assert_eq!(out.problems[0].cause, InstallCause::Other);
    assert_eq!(out.problems[0].exit_code, Some(2));
}

#[test]
fn an_install_that_exits_1_still_runs_the_retry() {
    let d = dist("exit-1-retry");
    let m = model(&[], &["lipsum"], &[(1, false), (0, true)]);
    let x = fake(&m);
    let cfg = Config::default();
    let out = Tlmgr::new(&d, &cfg, &x, &NullObserver)
        .install(&pkgs(&["lipsum"]))
        .unwrap();
    assert_eq!(x.count("tlmgr install"), 2);
    assert_eq!(x.count("tlmgr update"), 1);
    assert_eq!(out.installed, ["lipsum"]);
}

#[test]
fn a_failed_update_self_is_kept_as_a_warning_when_the_install_then_succeeds() {
    let d = dist("update-fails-install-ok");
    let m = model(&[], &["a"], &[(1, false), (0, true)]);
    let x = fake(&m);
    m.raw("update", fixture("update-self-unreachable"));
    let cfg = Config::default();
    let out = Tlmgr::new(&d, &cfg, &x, &NullObserver)
        .install(&pkgs(&["a"]))
        .unwrap();
    assert_eq!(x.count("tlmgr install"), 2, "the install ran again");
    assert_eq!(out.installed, ["a"]);
    assert!(out.failed.is_empty() && out.problems.is_empty());
    assert_eq!(out.update_warnings.len(), 1, "{:?}", out.update_warnings);
    let w = &out.update_warnings[0];
    assert_eq!(w.args, ["update", "--self"]);
    assert_eq!(w.cause, InstallCause::DownloadFailed);
    assert_eq!(w.exit_code, Some(1));
    assert!(
        w.stderr.contains("could not get texlive.tlpdb"),
        "{}",
        w.stderr
    );
}

#[test]
fn when_update_self_and_the_install_both_fail_both_stderr_texts_are_kept() {
    let d = dist("update-fails-install-fails");
    let m = model(&[], &[], &[(1, false), (1, false)]);
    let x = fake(&m);
    m.raw("update", fixture("update-self-unreachable"));
    m.raw("install", fixture("install-nosuch"));
    m.raw("install", fixture("install-nosuch"));
    let cfg = Config::default();
    let out = Tlmgr::new(&d, &cfg, &x, &NullObserver)
        .install(&pkgs(&["nosuch_zzz"]))
        .unwrap();
    assert_eq!(out.failed, ["nosuch_zzz"]);
    assert_eq!(out.problems.len(), 1, "{:?}", out.problems);
    assert!(out.problems[0].stderr.contains("not present in repository"));
    assert_eq!(out.update_warnings.len(), 1, "{:?}", out.update_warnings);
    assert!(
        out.update_warnings[0]
            .stderr
            .contains("could not get texlive.tlpdb")
    );
}

#[test]
fn an_interrupted_install_is_interrupted_and_never_a_silent_rejection() {
    // `exec` tests `interrupted()` before anything reads the reply, so an
    // install that exits 0, installs nothing, and is interrupted is reported
    // as an interruption, not classified.
    let d = dist("interrupted");
    let m = model(&[], &["a"], &[(0, false)]);
    let x = fake(&m);
    m.raw("install", Reply::ok().interrupts());
    let cfg = Config::default();
    let err = Tlmgr::new(&d, &cfg, &x, &NullObserver)
        .install(&pkgs(&["a"]))
        .unwrap_err();
    assert!(matches!(err, TlmgrError::Interrupted), "{err:?}");
}

// ---------- the cause of each captured failure ----------

/// The problems of an install of `names` whose every `tlmgr install` call
/// answers `reply` and installs nothing.
fn problems_for(test: &str, names: &[&str], reply: Reply) -> Vec<tinytex::InstallProblem> {
    let d = dist(test);
    let code = reply_code(&reply);
    let m = model(&[], names, &[(code, false), (code, false)]);
    let x = fake(&m);
    m.raw("install", reply.clone());
    m.raw("install", reply);
    let cfg = Config::default();
    let out = Tlmgr::new(&d, &cfg, &x, &NullObserver)
        .install(&pkgs(names))
        .unwrap();
    assert_eq!(out.failed, pkgs(names));
    out.problems
}

fn reply_code(reply: &Reply) -> i32 {
    reply.status_code()
}

fn causes(problems: &[tinytex::InstallProblem]) -> Vec<(InstallCause, Vec<String>)> {
    problems
        .iter()
        .map(|p| (p.cause, p.packages.clone()))
        .collect()
}

#[test]
fn an_unreachable_repository_is_a_download_failure() {
    let p = problems_for("unreachable", &["lipsum"], fixture("download-unreachable"));
    assert_eq!(
        causes(&p),
        [(InstallCause::DownloadFailed, pkgs(&["lipsum"]))]
    );
}

#[test]
fn a_missing_repository_is_a_download_failure() {
    let p = problems_for("repo-missing", &["lipsum"], fixture("repo-missing"));
    assert_eq!(
        causes(&p),
        [(InstallCause::DownloadFailed, pkgs(&["lipsum"]))]
    );
}

#[test]
fn a_repository_without_the_container_is_a_download_failure_though_tlmgr_exits_0() {
    let p = problems_for("local-good", &["fakegood"], fixture("local-good"));
    assert_eq!(
        causes(&p),
        [(InstallCause::DownloadFailed, pkgs(&["fakegood"]))]
    );
}

#[test]
fn an_outdated_tlmgr_is_its_own_cause() {
    let p = problems_for("outdated", &["animate"], fixture("install-tlmgr-outdated"));
    assert_eq!(
        causes(&p),
        [(InstallCause::TlmgrOutdated, pkgs(&["animate"]))]
    );
}

#[test]
fn an_unrecognized_failure_is_other_and_keeps_its_stderr() {
    let p = problems_for(
        "other",
        &["a"],
        Reply::code(1).stderr("tlmgr: something nobody has seen before\n"),
    );
    assert_eq!(causes(&p), [(InstallCause::Other, pkgs(&["a"]))]);
    assert_eq!(p[0].stderr, "tlmgr: something nobody has seen before");
}

#[test]
fn the_frozen_repository_banner_is_never_a_cause() {
    // The stderr of a successful install is the banner alone; an install that
    // exits 0 with it and installs nothing is a silent rejection.
    for name in ["install-ok", "install-present", "install-again"] {
        let p = problems_for(&format!("banner-{name}"), &["a"], fixture(name));
        assert_eq!(
            causes(&p),
            [(InstallCause::SilentRejection, pkgs(&["a"]))],
            "{name}"
        );
        assert_eq!(p[0].stderr, "", "{name}: the excerpt drops the banner");
    }
}

#[test]
fn a_silent_rejection_names_only_the_packages_still_missing() {
    // A platform-suffixed name is reported by `tlmgr info` under the name
    // requested (checked against a real tree, 2026-12-01), so it counts as
    // installed and only the other name is rejected.
    let d = dist("silent-mixed");
    let m = model(&[], &["kpathsea.universal-darwin"], &[(0, true), (0, true)]);
    let x = fake(&m);
    let cfg = Config::default();
    let out = Tlmgr::new(&d, &cfg, &x, &NullObserver)
        .install(&pkgs(&["kpathsea.universal-darwin", "fakebad"]))
        .unwrap();
    assert_eq!(out.installed, ["kpathsea.universal-darwin"]);
    assert_eq!(out.failed, ["fakebad"]);
    assert_eq!(
        causes(&out.problems),
        [(InstallCause::NotInRepository, pkgs(&["fakebad"]))],
        "the model names an uninstallable package as not present"
    );

    let d = dist("silent-mixed-0");
    let m = model(&[], &["kpathsea.universal-darwin"], &[(0, true), (0, true)]);
    let x = fake(&m);
    // Exit 0 with only the banner, as a real silent rejection replies.
    m.raw("install", fixture("install-ok"));
    m.raw("install", fixture("install-ok"));
    let out = Tlmgr::new(&d, &cfg, &x, &NullObserver)
        .install(&pkgs(&["kpathsea.universal-darwin", "fakebad"]))
        .unwrap();
    assert_eq!(out.failed, ["fakebad"]);
    assert_eq!(
        causes(&out.problems),
        [(InstallCause::SilentRejection, pkgs(&["fakebad"]))]
    );
}

#[test]
fn each_package_takes_the_cause_its_own_line_gives() {
    // Two lines from captured replies in one stderr: a corrupt container for
    // one package and an unknown name for the other.
    let stderr = format!(
        "{}{}",
        super::tlmgr_model::fixture_text("pathrepo-bad", "stderr"),
        "tlmgr install: package nosuch_zzz not present in repository.\n"
    );
    let p = problems_for(
        "two-causes",
        &["fakebad", "nosuch_zzz"],
        Reply::code(1).stderr(stderr),
    );
    assert_eq!(
        causes(&p),
        [
            (InstallCause::ChecksumMismatch, pkgs(&["fakebad"])),
            (InstallCause::NotInRepository, pkgs(&["nosuch_zzz"])),
        ]
    );
}

// ---------- the year text outside `tlmgr update` ----------

/// `search-older-remote` and `update-self-older` carry the same text; any
/// `tlmgr` call against a newer repository prints it.
fn older_remote() -> Reply {
    fixture("search-older-remote")
}

#[test]
fn the_year_text_from_an_install_is_texlive_too_old_even_with_updates_off() {
    let d = dist("older-install-never");
    let m = model(&[], &["a"], &[(1, false)]);
    let x = fake(&m);
    m.raw("install", older_remote());
    let never = super::tlmgr_model::cfg_with(|c| c.tlmgr_update = tinytex::TlmgrUpdate::Never);
    let err = Tlmgr::new(&d, &never, &x, &NullObserver)
        .install(&pkgs(&["a"]))
        .unwrap_err();
    assert!(
        matches!(
            err,
            TlmgrError::TexLiveTooOld {
                local: 2025,
                remote: 2026
            }
        ),
        "{err:?}"
    );
    assert_eq!(x.count("tlmgr install"), 1);

    // The distribution is now known to be too old: an update skips at once.
    let cfg = Config::default();
    let x2 = fake(&model(&[], &[], &[]));
    let outcome = Tlmgr::new(&d, &cfg, &x2, &NullObserver)
        .update(tinytex::UpdateOpts::default())
        .unwrap();
    assert!(
        matches!(outcome, tinytex::UpdateOutcome::TexLiveTooOld { .. }),
        "{outcome:?}"
    );
    assert_eq!(x2.count("tlmgr update"), 0);
}

#[test]
fn the_year_text_from_an_install_skips_the_update_that_cannot_help() {
    let d = dist("older-install-auto");
    let m = model(&[], &["a"], &[(1, false)]);
    let x = fake(&m);
    m.raw("install", older_remote());
    let cfg = Config::default();
    let err = Tlmgr::new(&d, &cfg, &x, &NullObserver)
        .install(&pkgs(&["a"]))
        .unwrap_err();
    assert!(matches!(err, TlmgrError::TexLiveTooOld { .. }), "{err:?}");
    assert_eq!(x.count("tlmgr update"), 0, "{:?}", x.lines());
    assert_eq!(x.count("tlmgr install"), 1);
}

#[test]
fn the_year_text_from_a_search_is_texlive_too_old() {
    let d = dist("older-search");
    let x = tinytex::test_support::FakeTex::new();
    x.reply("tlmgr", &["search"], older_remote());
    let never = super::tlmgr_model::cfg_with(|c| c.tlmgr_update = tinytex::TlmgrUpdate::Never);
    let err = Tlmgr::new(&d, &never, &x, &NullObserver)
        .search_file(&tinytex::log::SearchTerm::File("/ocgbase.sty".into()))
        .unwrap_err();
    assert!(
        matches!(
            err,
            TlmgrError::TexLiveTooOld {
                local: 2025,
                remote: 2026
            }
        ),
        "{err:?}"
    );
}

// ---------- exit status 255 ----------

#[test]
fn status_255_without_the_outdated_text_is_other() {
    let p = problems_for(
        "s255-other",
        &["a"],
        Reply::code(255).stderr("Can't locate object method \"x\" via package \"y\"\n"),
    );
    assert_eq!(causes(&p), [(InstallCause::Other, pkgs(&["a"]))]);
}

#[test]
fn an_outdated_tlmgr_still_runs_update_self_and_a_second_install() {
    let d = dist("outdated-retry");
    let m = model(&[], &["animate"], &[(255, false), (0, true)]);
    let x = fake(&m);
    m.raw("install", fixture("install-tlmgr-outdated"));
    let cfg = Config::default();
    let out = Tlmgr::new(&d, &cfg, &x, &NullObserver)
        .install(&pkgs(&["animate"]))
        .unwrap();
    assert_eq!(
        super::tlmgr_model::without_info(x.lines()),
        [
            "tlmgr install animate",
            "tlmgr update --self",
            "fmtutil --sys --all",
            "tlmgr install animate"
        ]
    );
    assert_eq!(out.installed, ["animate"]);
    assert!(out.problems.is_empty());
}

// ---------- the error text ----------

#[test]
fn a_command_error_prints_a_bounded_excerpt_of_its_stderr() {
    let e = TlmgrError::Command {
        program: "tlmgr".into(),
        args: pkgs(&["install", "nosuch_zzz"]),
        code: Some(1),
        stderr: super::tlmgr_model::fixture_text("install-nosuch", "stderr"),
    };
    let text = e.to_string();
    assert!(
        text.starts_with("`tlmgr install nosuch_zzz` failed (exit status 1)\n"),
        "{text}"
    );
    assert!(text.contains("not present in repository"), "{text}");
    assert!(!text.contains("is frozen"), "{text}");

    let quiet = TlmgrError::Command {
        program: "tlmgr".into(),
        args: pkgs(&["install", "a"]),
        code: Some(1),
        stderr: "\n".into(),
    };
    assert_eq!(
        quiet.to_string(),
        "`tlmgr install a` failed (exit status 1)"
    );
}

#[test]
fn a_long_stderr_is_cut_to_its_last_lines() {
    let stderr: String = (1..=100).map(|i| format!("line {i}\n")).collect();
    let excerpt = tinytex::stderr_excerpt(&stderr);
    assert_eq!(excerpt.lines().count(), 20);
    assert!(excerpt.ends_with("line 100"), "{excerpt}");
    // 6002 bytes: a 2000-byte tail would start inside an `é`.
    let wide = format!("x{}y", "é".repeat(3000));
    let cut = tinytex::stderr_excerpt(&wide);
    assert!(cut.len() <= 2000, "{}", cut.len());
    assert!(cut.starts_with('é') && cut.ends_with('y'), "{cut}");
}

// ---------- what a corrupt or unreachable repository means ----------

fn one_problem(test: &str, name: &str, reply: Reply) -> tinytex::InstallProblem {
    let mut p = problems_for(test, &[name], reply);
    assert_eq!(p.len(), 1, "{p:?}");
    p.remove(0)
}

#[test]
fn a_checksum_mismatch_names_the_repository_and_the_per_run_option() {
    let p = one_problem("advice-checksum", "fakebad", fixture("pathrepo-bad"));
    assert_eq!(p.repository.as_deref(), Some("<repo>"));
    let advice = p.advice().expect("a checksum mismatch has advice");
    assert!(advice.contains("<repo>"), "{advice}");
    assert!(advice.contains("corrupt or incomplete"), "{advice}");
    assert!(advice.contains("try again later"), "{advice}");
    assert!(advice.contains("--repository URL"), "{advice}");
    assert!(advice.contains("Config::repository"), "{advice}");
    assert!(advice.contains("Config::tlmgr_opts"), "{advice}");
    assert!(!advice.contains("option repository"), "{advice}");
    assert!(
        !advice.contains("tlnet-final"),
        "no banner, so the tree is current: {advice}"
    );
}

#[test]
fn a_download_failure_names_the_repository_from_stderr() {
    let p = one_problem("advice-download", "lipsum", fixture("download-unreachable"));
    assert_eq!(p.repository.as_deref(), Some("http://127.0.0.1:9/tlnet"));
    let advice = p.advice().expect("a download failure has advice");
    assert!(advice.contains("http://127.0.0.1:9/tlnet"), "{advice}");
    assert!(advice.contains("could not be downloaded"), "{advice}");
    assert!(advice.contains("--repository URL"), "{advice}");
}

#[test]
fn a_frozen_tree_is_pointed_at_the_archive_for_its_year() {
    // The banner of `install-ok` (TeX Live 2025 is frozen) with the corrupt
    // container lines of `pathrepo-bad`.
    let stderr = format!(
        "{}{}",
        super::tlmgr_model::fixture_text("install-ok", "stderr"),
        super::tlmgr_model::fixture_text("pathrepo-bad", "stderr"),
    );
    let reply = Reply::code(0)
        .stdout(super::tlmgr_model::fixture_text("install-ok", "stdout"))
        .stderr(stderr);
    let p = one_problem("advice-frozen", "fakebad", reply);
    assert_eq!(p.cause, InstallCause::ChecksumMismatch);
    assert_eq!(
        p.repository.as_deref(),
        Some("https://ftp.math.utah.edu/pub/tex/historic/systems/texlive/2025/tlnet-final")
    );
    let advice = p.advice().unwrap();
    assert!(advice.contains("TeX Live 2025"), "{advice}");
    assert!(advice.contains("/2025/tlnet-final"), "{advice}");
}

#[test]
fn only_repository_failures_have_advice() {
    let p = one_problem("advice-none", "nosuch_zzz", fixture("install-nosuch"));
    assert_eq!(p.cause, InstallCause::NotInRepository);
    assert_eq!(p.advice(), None);
}
