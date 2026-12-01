//! The compile loop: a port of the R package's algorithm merged with Quarto
//! 1's extra layer, each difference decided in design section 3.1.
//!
//! One [`Session`] owns the state of one compile: the run counters, the
//! packages installed so far and the diagnostics. Every `Exec::run` result
//! goes through [`Session::exec`], which applies the cancellation rule: after
//! an `Err`, a non-zero exit or a command that changes the installation,
//! `interrupted()` is tested first and wins.

use std::collections::BTreeSet;
use std::ffi::{OsStr, OsString};
use std::io;
use std::path::{Path, PathBuf};
use std::process::Output;
use std::sync::LazyLock;

use regex::Regex;

use crate::config::Config;
use crate::detect::Distribution;
use crate::exec::{CommandSpec, Event, Exec, Observer};
use crate::log::{self, InstallFailure, SearchTerm};
use crate::tlmgr::{InstallCause, InstallOutcome, InstallProblem, Tlmgr, TlmgrError};

use super::place::{aux_files, move_file, stem_name, tweak_aux};
use super::{
    Bib, Clean, CompileError, CompileRequest, Compiled, Diagnostics, Driver, Engine, KeepLog,
    OnBibFailure, Recover, ToolFault, ToolKind,
};

/// The host facts a compile reads, injectable for tests.
pub(super) struct Platform {
    /// Build commands in their Windows forms.
    pub windows: bool,
    /// Reads inherited environment variables.
    pub env: super::EnvLookup,
}

pub(super) fn compile(
    dist: Option<&Distribution>,
    cfg: &Config,
    platform: Platform,
    tex: &Path,
    req: &CompileRequest,
    x: &dyn Exec,
    o: &dyn Observer,
) -> Result<Compiled, CompileError> {
    let mut s = Session::new(dist, cfg, tex, req, x, o)?;
    s.windows = platform.windows;
    s.env = platform.env;
    let result = match (req.driver, req.engine) {
        (Driver::Builtin, Engine::Tectonic) => s.tectonic(),
        (Driver::Builtin, _) => s.builtin(),
        (Driver::Latexmk, _) => s.latexmk(),
    };
    s.finish(result)
}

/// The result of one engine run.
struct Run {
    code: Option<i32>,
    stdout: String,
    stderr: String,
    log: String,
    success: bool,
}

/// What an install attempt did.
enum Attempt {
    Ran(InstallOutcome),
    /// Nothing to install, or these packages were the last attempt.
    Skipped,
    Failed(TlmgrError),
}

struct Session<'a> {
    dist: Option<&'a Distribution>,
    req: &'a CompileRequest,
    x: &'a dyn Exec,
    o: &'a dyn Observer,
    tlmgr: Option<Tlmgr<'a>>,
    /// The `.tex` file's directory: the working directory of every command.
    dir: PathBuf,
    file_name: OsString,
    stem: OsString,
    out_dir: PathBuf,
    min: u32,
    max: u32,
    /// Every engine run, failed ones included.
    runs: u32,
    /// Successful engine runs: what `max_runs` bounds.
    counted: u32,
    installed: Vec<String>,
    last_attempt: Vec<String>,
    diag: Diagnostics,
    windows: bool,
    /// Reads inherited environment variables.
    env: super::EnvLookup,
    /// The auxiliary files that existed before the run (after the stale log
    /// and output were removed); `None` until the run starts, so a request
    /// rejected up front touches nothing.
    before: Option<BTreeSet<OsString>>,
}

/// The flags that already choose the output format of `latexmk` (Quarto 1's
/// `kLatexMkEngineFlags`, `latex.ts:43-50` at `v1.12.3`).
const LATEXMK_FORMAT_FLAGS: &[&str] = &["-pdf", "-pdfdvi", "-pdfps", "-pdflua", "-pdfxe", "-pdf-"];

/// The package that provides a command, when the search names none
/// (`packagesForCommand`, `latex.ts:292-298`).
fn package_for_command(tool: &str) -> String {
    match tool {
        "texindy" => "xindy".to_owned(),
        other => other.to_owned(),
    }
}

/// `dir/name`, or on Windows `dir/name` with an executable extension, when
/// the file exists.
fn find_in_bin(dir: &Path, name: &str) -> Option<PathBuf> {
    let exts: &[&str] = if cfg!(windows) {
        &["", ".exe", ".bat", ".cmd"]
    } else {
        &[""]
    };
    exts.iter()
        .map(|e| dir.join(format!("{name}{e}")))
        .find(|p| p.is_file())
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// The outcome of an install that ran: `Ok` when at least one package landed
/// or nothing was missing, so the caller runs its tool again. The update-and-
/// retry already ran inside `install`, so when nothing landed, running again
/// cannot help (decided 2026-11-24): that, and an install that failed outright,
/// is a `PackageInstall` error with the packages and the causes.
fn install_result(pkgs: &[String], attempt: Attempt) -> Result<(), CompileError> {
    match attempt {
        Attempt::Ran(out) if out.installed.is_empty() && !out.failed.is_empty() => {
            Err(CompileError::PackageInstall {
                reason: InstallFailure::InstallFailed,
                source: TlmgrError::Failed {
                    message: nothing_installed(&out),
                },
                packages: pkgs.to_vec(),
                problems: out.problems,
                update_warnings: out.update_warnings,
            })
        }
        Attempt::Ran(_) | Attempt::Skipped => Ok(()),
        Attempt::Failed(e) => Err(CompileError::PackageInstall {
            reason: match e {
                TlmgrError::TexLiveTooOld { .. } => InstallFailure::TexLiveTooOld,
                _ => InstallFailure::InstallFailed,
            },
            problems: not_writable_problem(pkgs, &e).into_iter().collect(),
            source: e,
            packages: pkgs.to_vec(),
            update_warnings: Vec::new(),
        }),
    }
}

/// The [`InstallCause::NoWritePermission`] problem of a failed pre-flight.
fn not_writable_problem(pkgs: &[String], e: &TlmgrError) -> Option<InstallProblem> {
    matches!(e, TlmgrError::NotWritable { .. }).then(|| {
        InstallProblem::new(
            pkgs.to_vec(),
            InstallCause::NoWritePermission,
            None,
            &e.to_string(),
        )
    })
}

/// Why an install left every package missing: one `packages: cause` clause
/// per problem.
fn nothing_installed(out: &InstallOutcome) -> String {
    let why: Vec<String> = if out.problems.is_empty() {
        vec![out.failed.join(", ")]
    } else {
        out.problems.iter().map(ToString::to_string).collect()
    };
    format!("nothing was installed: {}", why.join("; "))
}

/// A kpathsea search-path value (`TEXINPUTS`, `BSTINPUTS`): each of `paths`
/// followed by `;`, then the `inherited` value unchanged. With nothing
/// inherited (unset or empty) the value ends in `;`, an empty entry, which
/// kpathsea fills with its default places. An inherited value decides that
/// itself: one with no empty entry left the defaults out on purpose, and
/// still does. kpathsea takes `;` as a separator on every platform (and `:`
/// as well on unix), so the two can be mixed.
pub(crate) fn input_path_var(paths: &[PathBuf], inherited: Option<&std::ffi::OsStr>) -> OsString {
    let mut value = OsString::new();
    for p in paths {
        value.push(p);
        value.push(";");
    }
    if let Some(rest) = inherited {
        value.push(rest);
    }
    value
}

/// The `.tex` file's stem, as the bytes it has ([`stem_name`]).
pub(crate) fn stem_of(tex: &Path) -> OsString {
    tex.file_stem().map(OsStr::to_os_string).unwrap_or_default()
}

/// Whether `name` is an engine (the TeX engines and `latexmk`) or an
/// auxiliary tool.
fn kind_of(name: &str) -> ToolKind {
    match name {
        "pdflatex" | "xelatex" | "lualatex" | "latexmk" => ToolKind::Engine,
        _ => ToolKind::Auxiliary,
    }
}

/// `lipo`'s usage text at the start of a line: what a universal binary that
/// calls `lipo -extract_family` prints where that option is rejected.
static LIPO_USAGE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?m)^usage: lipo <input_file> <command>").expect("valid regex"));

/// The most lines of a tool's output kept in [`CompileError::ToolIncompatible`].
const TOOL_OUTPUT_LINES: usize = 20;

/// [`CompileError::ToolIncompatible`] for a failed run of `tool` whose
/// output shows it cannot run here; `None` for an ordinary failure. Decided
/// by the text, never by the exit status.
fn incompatible(tool: &str, out: &Output) -> Option<CompileError> {
    let stderr = text(&out.stderr);
    let stdout = text(&out.stdout);
    let shown = [&stderr, &stdout]
        .into_iter()
        .find(|t| LIPO_USAGE.is_match(t))?;
    let output = shown
        .lines()
        .skip_while(|l| !LIPO_USAGE.is_match(l))
        .take(TOOL_OUTPUT_LINES)
        .collect::<Vec<_>>()
        .join("\n");
    Some(CompileError::ToolIncompatible {
        tool: tool.to_owned(),
        fault: ToolFault::LipoExtractFamily,
        macos: macos_version(),
        output,
        exit_code: out.status.code(),
    })
}

/// The macOS product version, read from `SystemVersion.plist` (no process is
/// spawned); `None` elsewhere or when it cannot be read.
fn macos_version() -> Option<String> {
    if !cfg!(target_os = "macos") {
        return None;
    }
    let plist = std::fs::read_to_string("/System/Library/CoreServices/SystemVersion.plist").ok()?;
    let re = Regex::new(r"<key>ProductVersion</key>\s*<string>([^<]+)</string>").ok()?;
    re.captures(&plist).map(|c| c[1].to_owned())
}

/// `\citation`, `\bibdata` and `\bibstyle` all present (`containsBiblioData`,
/// `pdf.ts:589-593` at `v1.12.3`; R `require_bibtex`).
fn aux_wants_bibtex(aux: &str) -> bool {
    let has = |marker: &str| aux.lines().any(|l| l.starts_with(marker));
    has("\\citation{") && has("\\bibdata{") && has("\\bibstyle{")
}

/// The last lines of a tool log, for an error message.
fn excerpt(text: &str) -> String {
    let lines: Vec<&str> = text.trim().lines().collect();
    let from = lines.len().saturating_sub(40);
    lines[from..].join("\n")
}

impl<'a> Session<'a> {
    fn new(
        dist: Option<&'a Distribution>,
        cfg: &'a Config,
        tex: &Path,
        req: &'a CompileRequest,
        x: &'a dyn Exec,
        o: &'a dyn Observer,
    ) -> Result<Self, CompileError> {
        let dir = match tex.parent() {
            Some(p) if !p.as_os_str().is_empty() => p.to_path_buf(),
            _ => PathBuf::from("."),
        };
        let file_name = tex
            .file_name()
            .ok_or_else(|| CompileError::InvalidRequest {
                message: format!("`{}` is not a file name", tex.display()),
            })?
            .to_owned();
        let stem = stem_of(tex);
        let out_dir = match &req.output_dir {
            Some(d) => dir.join(d),
            None => dir.clone(),
        };
        let (min, max) = req.run_bounds();
        let tlmgr = match (dist, req.auto_install, req.driver) {
            (Some(d), true, Driver::Builtin) => Some(Tlmgr::new(d, cfg, x, o)),
            _ => None,
        };
        Ok(Self {
            dist,
            req,
            x,
            o,
            tlmgr,
            dir,
            file_name,
            stem,
            out_dir,
            min,
            max,
            runs: 0,
            counted: 0,
            installed: Vec::new(),
            last_attempt: Vec::new(),
            diag: Diagnostics::default(),
            windows: cfg!(windows),
            env: |name| std::env::var_os(name),
            before: None,
        })
    }

    // ---------- paths and commands ----------

    fn out_file(&self, ext: &str) -> PathBuf {
        self.out_dir.join(stem_name(&self.stem, ext))
    }

    /// An auxiliary file's path as the tools see it: relative to the `.tex`
    /// directory, which is their working directory.
    fn rel(&self, name: impl AsRef<Path>) -> PathBuf {
        match &self.req.output_dir {
            Some(d) => d.join(name),
            None => name.as_ref().to_path_buf(),
        }
    }

    fn read(&self, path: &Path) -> Option<String> {
        std::fs::read(path).ok().map(|b| text(&b))
    }

    /// A command for `name`: `override_path` first (a path that does not
    /// exist is `EngineNotFound`, never a fall-through), then the
    /// distribution's `bin_dir`, then the bare name for `PATH` (which has
    /// `bin_dir` in front). `input_paths` become `TEXINPUTS` and `BSTINPUTS`, in
    /// front of any inherited value ([`input_path_var`]).
    fn tool(
        &self,
        name: &str,
        override_path: &Option<PathBuf>,
    ) -> Result<CommandSpec, CompileError> {
        let mut spec = match self.dist {
            Some(d) => d.command(name),
            None => CommandSpec::new(name),
        };
        match override_path {
            Some(p) if !p.exists() => {
                return Err(CompileError::EngineNotFound {
                    kind: kind_of(name),
                    tool: name.to_owned(),
                });
            }
            Some(p) => spec.program = p.clone(),
            None => {
                spec.program = self
                    .dist
                    .and_then(|d| find_in_bin(&d.bin_dir, name))
                    .unwrap_or_else(|| PathBuf::from(name));
            }
        }
        spec.cwd = Some(self.dir.clone());
        if !self.req.input_paths.is_empty() {
            for var in ["TEXINPUTS", "BSTINPUTS"] {
                let inherited = (self.env)(var);
                let value = input_path_var(&self.req.input_paths, inherited.as_deref());
                spec.env.push((var.into(), value));
            }
        }
        Ok(spec)
    }

    fn engine_program(&self) -> Result<&'static str, CompileError> {
        match self.req.engine {
            Engine::PdfLatex | Engine::XeLatex | Engine::LuaLatex | Engine::Latexmk => {
                Ok(self.req.engine.program())
            }
            Engine::Tectonic => Err(CompileError::InvalidRequest {
                message: "`tectonic` does not take part in the rerun loop".to_owned(),
            }),
        }
    }

    /// Runs one command under the cancellation rule.
    fn exec(
        &self,
        spec: &CommandSpec,
        tool: &str,
        is_engine: bool,
    ) -> Result<Output, CompileError> {
        let result = self.x.run(spec);
        let failed = !matches!(&result, Ok(out) if out.status.success());
        if (failed || spec.changes_installation) && self.x.interrupted() {
            return Err(CompileError::Cancelled);
        }
        result.map_err(|e| {
            if e.kind() == io::ErrorKind::NotFound {
                if is_engine && self.dist.is_none() {
                    CompileError::NoTexInstallation
                } else {
                    CompileError::EngineNotFound {
                        tool: tool.to_owned(),
                        kind: if is_engine {
                            ToolKind::Engine
                        } else {
                            ToolKind::Auxiliary
                        },
                    }
                }
            } else {
                CompileError::Io(e)
            }
        })
    }

    /// [`Session::exec`], and when the program is missing and auto-install
    /// is on: search for the package that provides it, install it, and try
    /// once more.
    fn exec_tool(
        &mut self,
        mut spec: CommandSpec,
        tool: &str,
        is_engine: bool,
        searchable: bool,
    ) -> Result<Output, CompileError> {
        match self.exec(&spec, tool, is_engine) {
            Err(CompileError::EngineNotFound { .. }) if searchable && self.can_install() => {
                self.install_tool(tool)?;
                if let Some(p) = self.dist.and_then(|d| find_in_bin(&d.bin_dir, tool)) {
                    spec.program = p;
                }
                self.exec(&spec, tool, is_engine)
            }
            other => other,
        }
    }

    /// Locates the package that provides `tool` with `tlmgr search` (falling
    /// back to the tool's own name, `xindy` for `texindy`) and installs it.
    /// A failed search, and an install that left the package missing, are
    /// `PackageInstall` errors; an install that succeeded but did not provide
    /// the tool shows as the retry still not finding it.
    fn install_tool(&mut self, tool: &str) -> Result<(), CompileError> {
        let Some(tlmgr) = &self.tlmgr else {
            return Ok(());
        };
        // `search --global` writes the tree, so on a read-only one it would
        // fail first and hide the cause.
        if let Err(e) = tlmgr.check_writable() {
            return install_result(&[], Attempt::Failed(e));
        }
        self.emit(Event::Searching {
            term: SearchTerm::File(format!("/{tool}")),
        });
        let mut pkgs = match tlmgr.search_file(&SearchTerm::File(format!("/{tool}"))) {
            Ok(found) => found,
            Err(e) => return Err(self.search_error(e)),
        };
        if pkgs.is_empty() {
            pkgs.push(package_for_command(tool));
        }
        match self.attempt(&pkgs)? {
            // Nothing new to try: the caller's retry reports the tool.
            Attempt::Skipped => Ok(()),
            attempt => install_result(&pkgs, attempt),
        }
    }

    fn emit(&self, e: Event) {
        self.o.event(&e);
    }

    /// Starts the run: creates `output_dir`, removes the stale `.log` and
    /// output (the only deletions of files that existed before the run: a
    /// run that exits 0 without writing a file must not pass on the last
    /// build's), and records which auxiliary files exist.
    fn prepare(&mut self) -> Result<(), CompileError> {
        if self.req.output_dir.is_some() {
            std::fs::create_dir_all(&self.out_dir)?;
        }
        for stale in [self.out_file("log"), self.out_file("pdf")] {
            match std::fs::remove_file(&stale) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e.into()),
                _ => {}
            }
        }
        let before = aux_files(&self.stem)
            .into_iter()
            .filter(|n| self.out_dir.join(n).exists())
            .collect();
        self.before = Some(before);
        Ok(())
    }

    // ---------- the engine ----------

    fn engine_once(&mut self) -> Result<Run, CompileError> {
        let program = self.engine_program()?;
        self.runs += 1;
        self.emit(Event::RunningEngine { run: self.runs });
        let latexmk = self.req.engine == Engine::Latexmk;
        let override_path = if latexmk {
            self.req.tools.latexmk.clone()
        } else {
            self.req.tools.engine.clone()
        };
        let mut spec = self.tool(program, &override_path)?;
        if latexmk {
            // Quarto 1's `computeEngineArgs` (`latex.ts:79-94`).
            spec.args.push("-interaction=batchmode".into());
            spec.args.push("-halt-on-error".into());
            if !self
                .req
                .engine_args
                .iter()
                .any(|a| LATEXMK_FORMAT_FLAGS.contains(&a.as_str()))
            {
                spec.args.push("-pdf".into());
            }
            spec.args.push("-quiet".into());
        } else {
            spec.args.push("-halt-on-error".into());
            spec.args.push("-interaction=batchmode".into());
        }
        if let Some(d) = &self.req.output_dir {
            let mut arg = OsString::from("-output-directory=");
            arg.push(d);
            spec.args.push(arg);
        }
        spec.args
            .extend(self.req.engine_args.iter().map(Into::into));
        spec.args.push(self.file_name.clone());
        let out = self.exec_tool(spec, program, true, override_path.is_none())?;
        Ok(self.finish_run(&out))
    }

    fn finish_run(&self, out: &Output) -> Run {
        Run {
            code: out.status.code(),
            stdout: text(&out.stdout),
            stderr: text(&out.stderr),
            log: self.read(&self.out_file("log")).unwrap_or_default(),
            success: out.status.success() && self.out_file("pdf").exists(),
        }
    }

    /// The error of a failed run: `NoOutput` when the engine exited cleanly
    /// and nothing in the log explains the missing file.
    fn failure(&self, run: &Run) -> CompileError {
        let missing = log::missing_packages(&run.log, self.missfont().as_deref());
        let error = log::latex_error(&run.log, Some(&run.stderr));
        if run.code == Some(0) && error.is_none() && missing.is_empty() {
            return CompileError::NoOutput;
        }
        let log_path = self.out_file("log");
        let (summary, hints) = match error {
            Some(e) => (Some(e.summary), e.hints),
            None => (None, Vec::new()),
        };
        CompileError::Latex {
            summary,
            hints,
            log: log_path.exists().then_some(log_path),
            missing,
            stdout: run.stdout.clone(),
            stderr: run.stderr.clone(),
            exit_code: run.code,
        }
    }

    fn missfont(&self) -> Option<String> {
        self.read(&self.out_dir.join("missfont.log"))
    }

    /// One engine run with recovery. A failed run is retried after a package
    /// install: after the first run always, and after later runs only with
    /// [`Recover::EveryRun`]. A failed run that is retried does not count
    /// toward `max_runs`; only a successful one does.
    fn engine_run(&mut self, first: bool) -> Result<Run, CompileError> {
        loop {
            let run = self.engine_once()?;
            if run.success {
                self.counted += 1;
                return Ok(run);
            }
            if first || self.req.recover == Recover::EveryRun {
                self.recover(&run)?;
            } else {
                return Err(self.failure(&run));
            }
        }
    }

    // ---------- packages ----------

    fn can_install(&self) -> bool {
        self.tlmgr.is_some()
    }

    /// Installs, at most once per distinct set (Quarto 1's `lastPkgs`). Only
    /// cancellation is an error.
    fn attempt(&mut self, pkgs: &[String]) -> Result<Attempt, CompileError> {
        let Some(tlmgr) = &self.tlmgr else {
            return Ok(Attempt::Skipped);
        };
        if pkgs.iter().all(|p| self.last_attempt.contains(p)) {
            return Ok(Attempt::Skipped);
        }
        self.last_attempt = pkgs.to_vec();
        let result = tlmgr.install(pkgs);
        if matches!(result, Err(TlmgrError::Interrupted)) || self.x.interrupted() {
            return Err(CompileError::Cancelled);
        }
        match result {
            Err(e) => Ok(Attempt::Failed(e)),
            Ok(out) => {
                for p in &out.installed {
                    if !self.installed.contains(p) {
                        self.installed.push(p.clone());
                    }
                }
                self.diag
                    .notices
                    .extend(out.warnings.iter().map(|w| w.message.clone()));
                Ok(Attempt::Ran(out))
            }
        }
    }

    /// The packages a log asks for, through `tlmgr search`.
    fn packages_for(
        &self,
        text: &str,
        missfont: Option<&str>,
    ) -> Result<Vec<String>, CompileError> {
        let Some(tlmgr) = &self.tlmgr else {
            return Ok(Vec::new());
        };
        tlmgr
            .packages_for_log(text, missfont)
            .map_err(|e| self.search_error(e))
    }

    /// The compile error for a failed `tlmgr search`: cancelled when the
    /// operation was interrupted, `TexLiveTooOld` for the year text, and
    /// otherwise `SearchFailed` with the search's stderr as its one problem.
    fn search_error(&self, e: TlmgrError) -> CompileError {
        if matches!(e, TlmgrError::Interrupted) || self.x.interrupted() {
            return CompileError::Cancelled;
        }
        let reason = match e {
            TlmgrError::TexLiveTooOld { .. } => InstallFailure::TexLiveTooOld,
            _ => InstallFailure::SearchFailed,
        };
        CompileError::PackageInstall {
            reason,
            problems: crate::tlmgr::search_problem(&e).into_iter().collect(),
            source: e,
            packages: Vec::new(),
            update_warnings: Vec::new(),
        }
    }

    /// Installs what a failed run asks for, so the caller can run again.
    fn recover(&mut self, run: &Run) -> Result<(), CompileError> {
        if !self.can_install() {
            return Err(self.failure(run));
        }
        let missfont = self.missfont();
        if log::missing_packages(&run.log, missfont.as_deref()).is_empty() {
            return Err(self.failure(run));
        }
        // Before the search, which writes the tree (see `install_tool`).
        if let Some(tlmgr) = &self.tlmgr
            && let Err(e) = tlmgr.check_writable()
        {
            return install_result(&[], Attempt::Failed(e));
        }
        let pkgs = self.packages_for(&run.log, missfont.as_deref())?;
        if pkgs.is_empty() {
            return Err(CompileError::PackageInstall {
                reason: InstallFailure::NoMatch,
                source: TlmgrError::Failed {
                    message: "no package contains the files the log asks for".to_owned(),
                },
                packages: Vec::new(),
                problems: Vec::new(),
                update_warnings: Vec::new(),
            });
        }
        match self.attempt(&pkgs)? {
            Attempt::Skipped => Err(CompileError::PackageInstall {
                reason: InstallFailure::InstallFailed,
                source: TlmgrError::Failed {
                    message: format!(
                        "the engine still asks for {} after an install attempt",
                        pkgs.join(", ")
                    ),
                },
                packages: pkgs.clone(),
                problems: Vec::new(),
                update_warnings: Vec::new(),
            }),
            attempt => install_result(&pkgs, attempt),
        }
    }

    // ---------- the loop ----------

    fn builtin(&mut self) -> Result<Compiled, CompileError> {
        self.engine_program()?;
        self.prepare()?;
        let mut run = self.initial()?;

        let mut index_created = false;
        if self.current("idx") {
            // bookdown#1274: the index needs a fresh `.idx`, so run once first.
            if self.counted < self.max {
                run = self.engine_run(false)?;
            } else {
                self.diag.max_runs_reached = true;
            }
            self.make_index()?;
            index_created = true;
        }
        let bib_created = self.bibliography()?;

        let mut pending = index_created || bib_created || log::needs_rerun(&run.log);
        while pending || self.counted < self.min {
            if self.counted >= self.max {
                self.diag.max_runs_reached = true;
                break;
            }
            run = self.engine_run(false)?;
            pending = log::needs_rerun(&run.log);
        }

        self.diag.warnings = log::latex_warnings(&run.log);
        self.diag.accessibility = log::accessibility(&run.log);
        Ok(self.compiled())
    }

    /// The first run, repeated while installs of hyphenation files and
    /// modules ask for it.
    fn initial(&mut self) -> Result<Run, CompileError> {
        loop {
            let run = self.engine_run(true)?;
            let hyphenation = log::missing_hyphenation(&run.log);
            let mut wanted = hyphenation.clone();
            for module in log::missing_modules(&run.log) {
                if !wanted.contains(&module) {
                    wanted.push(module);
                }
            }
            let mut repeat = false;
            if !wanted.is_empty() && self.can_install() && self.counted < self.max {
                for file in &hyphenation {
                    self.emit(Event::InstallingHyphenation { file: file.clone() });
                }
                if let Attempt::Ran(out) = self.attempt(&wanted)? {
                    repeat = !out.installed.is_empty() || !out.failed.is_empty();
                }
            }
            if repeat {
                continue;
            }
            self.diag.missing_hyphenation = hyphenation;
            return Ok(run);
        }
    }

    // ---------- index ----------

    fn make_index(&mut self) -> Result<(), CompileError> {
        let (command, args) = match &self.req.index {
            Some(i) => (i.command.clone(), i.args.clone()),
            None => ("makeindex".to_owned(), Vec::new()),
        };
        self.emit(Event::MakingIndex {
            command: command.clone(),
        });
        let override_path = if command == "makeindex" {
            self.req.tools.makeindex.clone()
        } else {
            None
        };
        let mut spec = self.tool(&command, &override_path)?;
        spec.args.extend(args.iter().map(Into::into));
        spec.args
            .push(self.rel(stem_name(&self.stem, "idx")).into_os_string());
        let out = self.exec_tool(spec, &command, false, override_path.is_none())?;
        if !out.status.success()
            && let Some(e) = incompatible(&command, &out)
        {
            return Err(e);
        }
        let ilg = self.read(&self.out_file("ilg")).unwrap_or_default();
        let log_path = self.out_file("log");
        let log = log_path.exists().then_some(log_path);
        if !out.status.success() {
            let log_excerpt = log::index_error(&ilg)
                .or_else(|| (!ilg.trim().is_empty()).then(|| excerpt(&ilg)))
                .unwrap_or_else(|| text(&out.stderr));
            return Err(CompileError::Index { log_excerpt, log });
        }
        if let Some(log_excerpt) = log::index_error(&ilg) {
            return Err(CompileError::Index { log_excerpt, log });
        }
        Ok(())
    }

    /// Whether the output file with extension `ext` exists and is not older
    /// than the `.tex` file. A leftover from a run before the last edit, such
    /// as the `.bcf` of a document that has since dropped biblatex, must not
    /// pick the index or bibliography tool; the engine rewrites the live ones
    /// on every run. It is ignored, not deleted. When either time cannot be
    /// read, an existing file counts.
    fn current(&self, ext: &str) -> bool {
        let path = self.out_file(ext);
        let modified = |p: &Path| std::fs::metadata(p).and_then(|m| m.modified()).ok();
        match std::fs::metadata(&path) {
            Err(_) => false,
            Ok(_) => match (modified(&path), modified(&self.dir.join(&self.file_name))) {
                (Some(file), Some(tex)) => file >= tex,
                _ => true,
            },
        }
    }

    // ---------- bibliography ----------

    fn bib_choice(&self) -> Option<&'static str> {
        let bcf = self.current("bcf");
        let bibtex = || {
            self.current("aux")
                && self
                    .read(&self.out_file("aux"))
                    .is_some_and(|aux| aux_wants_bibtex(&aux))
        };
        match self.req.bib {
            Bib::Skip => None,
            Bib::Biber => bcf.then_some("biber"),
            Bib::Bibtex => bibtex().then_some("bibtex"),
            _ if bcf => Some("biber"),
            _ => bibtex().then_some("bibtex"),
        }
    }

    /// R's `tweak_aux`: `bibtex` on Windows, with no `tlmgr`, wants no `.bib`
    /// extension in `\\bibdata`.
    fn tweak_aux_file(&self) {
        let path = self.out_file("aux");
        if let Some(fixed) = self.read(&path).as_deref().and_then(tweak_aux) {
            let _ = std::fs::write(&path, fixed);
        }
    }

    /// Runs the bibliography tool; whether it ran.
    fn bibliography(&mut self) -> Result<bool, CompileError> {
        loop {
            let Some(tool) = self.bib_choice() else {
                return Ok(false);
            };
            self.emit(Event::RunningBibEngine {
                engine: tool.to_owned(),
            });
            let override_path = if tool == "biber" {
                self.req.tools.biber.clone()
            } else {
                self.req.tools.bibtex.clone()
            };
            if tool == "bibtex" && self.windows && self.dist.is_none() {
                self.tweak_aux_file();
            }
            let mut spec = self.tool(tool, &override_path)?;
            spec.args.push(self.rel(&self.stem).into_os_string());
            let out = self.exec_tool(spec, tool, false, override_path.is_none())?;
            if out.status.success() {
                return Ok(true);
            }
            // A tool that cannot run here fails the same way under either
            // `OnBibFailure`, like a missing one.
            if let Some(e) = incompatible(tool, &out) {
                return Err(e);
            }

            let blg = self.read(&self.out_file("blg")).unwrap_or_default();
            let log_path = self.out_file("log");
            let log = log_path.exists().then_some(log_path);
            let log_excerpt = if blg.trim().is_empty() {
                let stderr = text(&out.stderr);
                if stderr.trim().is_empty() {
                    text(&out.stdout)
                } else {
                    stderr
                }
            } else {
                excerpt(&blg)
            };
            let failure = CompileError::Bibliography {
                engine: tool.to_owned(),
                log_excerpt: log_excerpt.clone(),
                log,
            };

            // An ` open style file ` line asks for a `.bst` package; both
            // `OnBibFailure` settings install it, and a style that cannot be
            // installed is an error under either.
            if blg.contains(" open style file ") && self.can_install() {
                let pkgs = self.packages_for(&blg, None)?;
                if !pkgs.is_empty()
                    && let Attempt::Ran(_) = self.attempt(&pkgs)?
                {
                    continue;
                }
                return Err(failure);
            }
            return match self.req.on_bib_failure {
                OnBibFailure::Error => Err(failure),
                _ => {
                    self.diag.bibliography_failed = Some(format!("{tool}: {log_excerpt}"));
                    Ok(true)
                }
            };
        }
    }

    // ---------- latexmk ----------

    fn latexmk(&mut self) -> Result<Compiled, CompileError> {
        let req = self.req;
        let engine = match req.engine {
            Engine::PdfLatex | Engine::XeLatex | Engine::LuaLatex => req.engine.program(),
            other => {
                return Err(CompileError::InvalidRequest {
                    message: format!(
                        "`Driver::Latexmk` needs a TeX engine, not `{}`",
                        other.program()
                    ),
                });
            }
        };
        let defaults = (super::DEFAULT_MIN_RUNS, super::DEFAULT_MAX_RUNS);
        let mut conflicts = Vec::new();
        if (self.min, self.max) != defaults {
            conflicts.push("run counts");
        }
        if req.bib != Bib::Infer {
            conflicts.push("a bibliography tool");
        }
        if req.index.is_some() {
            conflicts.push("an index tool");
        }
        if !conflicts.is_empty() {
            return Err(CompileError::InvalidRequest {
                message: format!(
                    "`Driver::Latexmk` runs one delegated build and cannot also set {}",
                    conflicts.join(", ")
                ),
            });
        }
        if req.auto_install {
            self.diag.notices.push(
                "auto_install is ignored with Driver::Latexmk: latexmk cannot install packages"
                    .to_owned(),
            );
        }
        self.prepare()?;

        self.runs = 1;
        self.emit(Event::RunningEngine { run: 1 });
        let mut spec = self.tool("latexmk", &req.tools.latexmk)?;
        spec.args.push("-latexoption=-halt-on-error".into());
        spec.args.push("-interaction=batchmode".into());
        spec.args.push("-pdf".into());
        spec.args.push(format!("-pdflatex={engine}").into());
        if let Some(d) = &req.output_dir {
            let mut arg = OsString::from("-outdir=");
            arg.push(d);
            spec.args.push(arg);
        }
        spec.args.extend(req.engine_args.iter().map(Into::into));
        spec.args.push(self.file_name.clone());
        let out = self.exec(&spec, "latexmk", true)?;
        let run = self.finish_run(&out);
        if !run.success {
            return Err(self.failure(&run));
        }
        self.counted = 1;
        self.diag.warnings = log::latex_warnings(&run.log);
        self.diag.accessibility = log::accessibility(&run.log);
        Ok(self.compiled())
    }

    // ---------- tectonic ----------

    /// One call, then a check that the output exists: no log, no loop (R,
    /// `latex.R:124-126` at `7818777`). `--outdir` is the crate's addition.
    fn tectonic(&mut self) -> Result<Compiled, CompileError> {
        self.prepare()?;
        self.runs = 1;
        self.emit(Event::RunningEngine { run: 1 });
        let override_path = self.req.tools.tectonic.clone();
        let mut spec = self.tool("tectonic", &override_path)?;
        spec.args
            .extend(self.req.engine_args.iter().map(Into::into));
        if let Some(d) = &self.req.output_dir {
            spec.args.push("--outdir".into());
            spec.args.push(d.clone().into_os_string());
        }
        spec.args.push(self.file_name.clone());
        let out = self.exec_tool(spec, "tectonic", true, false)?;
        let run = self.finish_run(&out);
        if !run.success {
            return Err(self.failure(&run));
        }
        self.counted = 1;
        Ok(self.compiled())
    }

    // ---------- placement and cleanup ----------

    /// Places the output, then cleans up per `Clean` and `KeepLog`, on every
    /// outcome (a cancelled run counts as a failure).
    fn finish(&self, result: Result<Compiled, CompileError>) -> Result<Compiled, CompileError> {
        if self.before.is_none() {
            return result;
        }
        let result = result.and_then(|mut c| {
            if let Some(target) = &self.req.pdf_file {
                let target = self.dir.join(target);
                if target != c.pdf {
                    move_file(&c.pdf, &target, &|a, b| std::fs::rename(a, b))?;
                    c.pdf = target;
                }
            }
            Ok(c)
        });
        let (success, warnings) = match &result {
            Ok(c) => (true, !c.diagnostics.warnings.is_empty()),
            Err(_) => (false, false),
        };
        self.cleanup(success, warnings);
        let alive = |p: Option<PathBuf>| p.filter(|p| p.exists());
        match result {
            Ok(mut c) => {
                c.log = if self.req.engine == Engine::Tectonic {
                    None
                } else {
                    alive(c.log)
                };
                Ok(c)
            }
            Err(CompileError::Latex {
                summary,
                hints,
                log,
                missing,
                stdout,
                stderr,
                exit_code,
            }) => Err(CompileError::Latex {
                summary,
                hints,
                log: alive(log),
                missing,
                stdout,
                stderr,
                exit_code,
            }),
            Err(CompileError::Bibliography {
                engine,
                log_excerpt,
                log,
            }) => Err(CompileError::Bibliography {
                engine,
                log_excerpt,
                log: alive(log),
            }),
            Err(CompileError::Index { log_excerpt, log }) => Err(CompileError::Index {
                log_excerpt,
                log: alive(log),
            }),
            Err(other) => Err(other),
        }
    }

    /// Removes the auxiliary files this run created (R's `setdiff(files2,
    /// files1)`), never one that existed before it.
    fn cleanup(&self, success: bool, warnings: bool) {
        let Some(before) = &self.before else { return };
        match (self.req.clean, success) {
            (Clean::Never, _) | (Clean::OnSuccess, false) => return,
            _ => {}
        }
        let keep_log = match self.req.keep_log {
            KeepLog::Always => true,
            KeepLog::Never => false,
            KeepLog::OnFailure => !success,
            KeepLog::OnWarnings => !success || warnings,
        };
        let log_name = stem_name(&self.stem, "log");
        for name in aux_files(&self.stem) {
            if before.contains(&name) || (keep_log && name == log_name) {
                continue;
            }
            let _ = std::fs::remove_file(self.out_dir.join(&name));
        }
    }

    fn compiled(&mut self) -> Compiled {
        let log = self.out_file("log");
        Compiled {
            pdf: self.out_file("pdf"),
            output_kind: self.req.output,
            log: log.exists().then_some(log),
            runs: self.runs,
            installed_packages: std::mem::take(&mut self.installed),
            diagnostics: std::mem::take(&mut self.diag),
        }
    }
}
