# Changelog

## 0.2.1

### Fixed

- Concurrent processes no longer lose each other's `tlmgr` installs. The install lock was an
  in-process mutex, so separate processes (a test runner's per-test processes, a preview and
  a render) ran `tlmgr` at once, and `tlmgr` does not guard against that: eight concurrent
  installs all exited 0 and only one was recorded in `texlive.tlpdb`. The lock now also holds
  an advisory file lock on `<root>/.tinytex-rs.lock`. A tree where that file cannot be created
  or locked, or whose root is unknown, keeps the in-process lock only.

## 0.2.0

The API is still a `0.x` pre-release and is not frozen. This release breaks
the `0.1.0` API in several places; each break is listed under Changed.

Added since `0.1.0`: the `tinytex` command-line binary (`cli` feature:
`compile`, `detect`, `tlmgr` and `log`, with a versioned JSON contract), and
a cause for every install, search, and compile failure.

### Changed

- `aux_files` takes `impl AsRef<OsStr>` and returns `Vec<OsString>`, where it took `&str`
  and returned `Vec<String>`, so a stem that is not valid UTF-8 keeps its bytes. Callers that
  pass a `&str` still compile; callers that compare the names with `String`s break.
- `CompileError::EngineNotFound` gains `kind: ToolKind` (`Engine` or `Auxiliary`). A missing
  `bibtex`, `biber`, `makeindex`, or `texindy` is `Auxiliary`, and its message says
  "auxiliary tool", so a host no longer advises choosing another engine for it. This breaks
  code that constructs or destructures the variant without `..`.
- A `tlmgr install` that exits 2 is final: no `update --self`, no second install, and so
  no engine rerun when nothing landed. tlmgr exits 2 when it refuses, as for a tree it cannot
  write, and the update cannot change that. Other statuses keep the retry.
- `Distribution::is_writable` is true when a file can be created in `<root>/tlpkg`, the
  check tlmgr makes before it changes anything, for any TeX Live tree. It was R's
  `tlmgr_writable()` proxy: TinyTeX only, and the `tlmgr` script opened for writing, which
  passed a tree whose `tlpkg` is read-only. A tree with no `tlpkg` to probe is not writable.
  `is_writable_with` passes the `tlpkg` directory to its probe. The CLI's default for
  `--auto-install` follows.
- `detect::find`, `find_with`, and `find_tinytex` return `Result<Option<Distribution>,
  DetectError>`, and `Compiler::auto` returns `Result<Compiler, DetectError>`. An explicit
  setting that names no usable TeX, `Config::install_dir` (from `TINYTEX_DIR` or set by code)
  without `bin/*/tlmgr` or a `Config::tlmgr_path` that is missing or not executable, is
  `DetectError::InvalidSetting`, naming the setting and the path, where before detection
  fell through to the `tlmgr` on `PATH` or reported no installation. An install directory
  that exists but cannot be read is `DetectError::Unreadable` with its path. An empty
  `TINYTEX_DIR` is still unset. The CLI's `detect`, `tlmgr`, and `compile` report the first
  with code `invalid_setting` and the second with `io`, both exit 3. This breaks callers of
  the four functions. `DetectError::code()` is `detect.invalid_setting` or
  `detect.unreadable`, and its JSON form has `code` and `message`. A new
  `CompileError::Detect` carries it (`From<DetectError>`), so a host that locates the TeX
  for a compile can return it as a compile error; its code is the detect error's, and the
  CLI maps it as above.
- `Tlmgr::is_installed` returns `Result<bool, TlmgrError>`. A package `tlmgr` does not
  know is still `Ok(false)`; a real failure of `tlmgr info` is now the error, where before
  it counted as "not installed". This breaks callers of `is_installed`.
- `Tlmgr::info` returns an `InfoReply` with the rows (`rows`) and the requested names
  `tlmgr` reported as unknown (`unknown`), in place of the rows alone. This breaks callers
  of `info`.
- The JSON of `tinytex tlmgr info --json` gains an `unknown` field, the names listed in
  `InfoReply::unknown`. The change is additive, so `schema` stays 1.
- `tlmgr`, `fmtutil`, and `updmap` run with `LC_ALL=C`, so a user locale that is not
  installed no longer makes perl print warnings on every run. Engines and other tools keep
  the caller's locale.

### Added

- `CompileError::ToolIncompatible`, for a tool that exists but cannot run, with `ToolFault`,
  the macOS version, the first lines of its output, and its exit status. The one fault
  recognized is `ToolFault::LipoExtractFamily`: TinyTeX's universal `biber` 2.21 calls
  `lipo -extract_family`, which the `lipo` of macOS 27 rejects, so it prints `lipo`'s usage
  (plk/biber#510). It is matched on that usage line, whatever the exit status, for the
  bibliography and index tools, and is an error under either `OnBibFailure`. The crate does
  not thin the binary, which would change the TeX tree. The CLI reports it with code
  `tool_incompatible`, exit 3.
- A writability pre-flight. `Tlmgr::install`, and a compile before its `tlmgr search`
  (which writes `tlpkg/texlive.tlpdb.main.*`), create and remove a file in `<root>/tlpkg`
  first; on a read-only tree they fail at once with `TlmgrError::NotWritable` naming the
  directory, where before three `tlmgr` calls and an engine rerun ended in a generic
  install failure. A compile reports it as `PackageInstall` with an
  `InstallCause::NoWritePermission` problem. It is skipped where tlmgr skips its own check
  (`Config::usermode`, or `--usermode` or `--dry-run` in `Config::tlmgr_opts`) and when the
  tree has no `tlpkg`. A root that is not known, such as a macOS `texbin`, is found by
  canonicalizing the bin directory. New: `Tlmgr::check_writable`, `detect::dir_writable`,
  and `Distribution::tlpkg_dir`. The CLI reports it with code `not_writable`, exit 3.
- `InstallOutcome::problems` says why each package in `failed` is missing: one
  `InstallProblem` per `InstallCause` (no write permission, checksum mismatch, download
  failed, TeX Live too old, not in the repository, search failed, silent rejection, `tlmgr`
  outdated, or other), with the packages, the exit status, and a bounded excerpt of the last
  `tlmgr install`'s stderr. The cause is read from the captured real `tlmgr` text; the
  frozen-repository banner is ignored. An install that exits 0 and installs nothing is a
  silent rejection.
- `InstallOutcome::update_warnings` keeps each `tlmgr update` an install ran that failed
  (`UpdateWarning`: its arguments, cause, exit status, and stderr excerpt). A failed update
  still does not stop the install. Both new fields default when absent, so JSON from an
  earlier version still deserializes.
- `InstallProblem::repository` (the repository the failed call used, read from its output),
  `InstallProblem::frozen_year` (the year of the frozen-repository banner), and
  `InstallProblem::advice`, which, for a checksum mismatch or a failed download, says what
  happened, names the repository, and gives the options: try again later, or pass
  `--repository URL` to `tlmgr` for one run (`Config::tlmgr_opts`). It never suggests
  `tlmgr option repository`, which changes the saved setting. For a frozen tree it also
  names the frozen archive for its year. The crate never tries another repository itself.
- `CompileError::PackageInstall` gains `packages` (what the install tried), `problems`, and
  `update_warnings`, and its message adds each problem's advice and each failed update.
  This breaks code that builds the variant or destructures it without `..`. Its JSON form
  now carries `details` (the reason, the three fields, and the source error), and so does
  a `TlmgrError` for a failed command (program, arguments, exit status, stderr excerpt) or
  the year mismatch; the CLI prints them in its JSON errors. The changes are additive, so
  `schema` stays 1.
- Two events: `Event::SearchFailed { term, message }` after a `Searching` whose search
  failed, and `Event::InstallFailed { names, cause }`, one per problem of an install that
  left packages missing. Before, a failed search ended the progress at "finding package for
  X" and a failed install emitted nothing.
- `stderr_excerpt`, the bound every excerpt uses: the last 20 lines, at most 2000 bytes,
  without the frozen-repository banner.

### Fixed

- A `.tex` file whose name is not valid UTF-8 (possible on Linux) compiles. The compile
  carried the name's stem as lossy text, so every derived name (`.log`, `.pdf`, `.aux`,
  `.bcf`, `.idx`, the cleanup list) had a replacement character in place of the bad bytes
  and missed the files the engine wrote. The stem is now kept as an `OsString`.
- `CompileRequest::input_paths` no longer replaces an inherited `TEXINPUTS` or `BSTINPUTS`.
  The request's folders come first, each followed by `;`, then the inherited value
  unchanged, so its own empty entries still decide whether and where kpathsea adds its
  default places. With nothing inherited the value ends in `;`, as before.
- When an output cannot be renamed into place (another filesystem), it is copied next to
  the target and that copy renamed over it, so a viewer reading the old PDF never sees a
  partly written file.
- One installation reached both through a `texbin` link and through its own `bin/<arch>`
  is one registry entry, so the two share one install lock and one set of update flags.
- A `.bcf`, `.idx`, or `.aux` file older than the `.tex` file no longer picks `biber`,
  `makeindex`, or `bibtex`. Such a file is left over from a run before the last edit, such
  as the `.bcf` of a document that has since dropped biblatex; the engine rewrites the live
  ones on every run. The file is ignored, not deleted.
- The process-wide update flags no longer outlive what they describe. An update counts as
  done only when it succeeded, so a failed one runs again at the next install.
  `Tlmgr::set_repository` clears both the "update done" and the "TeX Live too old" flags,
  and so does a `tlpkg/texlive.tlpdb` that changed from outside the process (its time and
  size are recorded, and refreshed after each change the crate itself makes).
- `Tlmgr::search_file` and `Tlmgr::info` take the install lock, so they no longer run while
  another thread installs (`search --global` also rewrites files in `tlpkg`). The lock is
  in-process only; `install` uses lock-held variants internally.
- `Config::repository`, which the CLI's `--repository URL` sets, reached no `tlmgr` call, so
  the flag did nothing. Every `tlmgr` command now gets `--repository URL` after `--usermode`,
  for that call only; the saved `tlmgr option repository` never changes, and the `option`
  action itself stays bare. A repository in `Config::tlmgr_opts` (`--repository`,
  `--repo`, or `--location`) wins. The advice for a corrupt or unreachable repository names
  the CLI flag and `Config::repository` as well as `Config::tlmgr_opts`.
- A failed on-demand tool install (a missing `bibtex`, `biber`, `texindy`, or engine) is
  reported as `PackageInstall` with the packages and causes, in place of `EngineNotFound`
  for the tool. Before, the install's result was dropped, so an install that failed, or an
  installed-check that failed, looked like a tool that does not exist. An install that
  succeeds without providing the tool is still `EngineNotFound`.
- A failed `tlmgr search` is no longer reported as "no matching package". When no search
  for a log's missing files finds a package, `Tlmgr::packages_for_log` returns the first
  search error (the year mismatch before any other), and the compile fails with
  `PackageInstall` and reason `TexLiveTooOld`, or the new reason `SearchFailed` with the
  search's stderr as its one problem; before, the error was dropped, and the compile's
  mapping turned any search error into `Cancelled`. A search that finds packages while
  another fails still installs what it found. An on-demand tool install whose search fails
  reports the same error in place of a missing tool.
- The message of `TlmgrError::Command` now includes a bounded excerpt of the command's
  stderr on the lines after its first, so a failed `tlmgr` call says why. The message of
  `CompileError::PackageInstall` prints its reason as words (`no matching package`), not
  as a Rust identifier. Failures that are not one process failing (no package found for the
  log, the engine still asking after an install) are now `TlmgrError::Failed`, not a
  `Command` error with an invented command line.
- A compile whose package install, after the `update --self` retry, left every package
  missing now fails at once with `PackageInstall` and the cause of each package, in place of
  rerunning the engine and reporting that it "still asks for" them. The engine is rerun when
  at least one package landed. Hyphenation and module installs keep rerunning. A new error,
  `TlmgrError::Failed` (`tlmgr.failed`), carries a failure that is not one process failing.
- `Tlmgr::install` no longer accepts exit status 255 as a success. It is Perl's `die`, as
  when `tlmgr` itself must be updated first; the install now retries after `update --self`
  as for any other failure, and the cause of that text is `InstallCause::TlmgrOutdated`.
  Quarto 1 accepts 255.
- The year text (`Local TeX Live (2025) is older than remote repository (2026)`) is read
  from `tlmgr install` and `tlmgr search` as well as from `tlmgr update`, so it is no longer
  lost when updates are off (`TlmgrUpdate::Never`). `Tlmgr::install` then fails with
  `TexLiveTooOld` without running the `update --self` that cannot help, and
  `Tlmgr::search_file` fails with `TexLiveTooOld` in place of a command error.
- `missing_packages` no longer reports a loaded tikz library when the log has some other tikz error, and no longer reports `l3backend` for an ordinary undefined control sequence. Both narrow the upstream R behavior: the tikz matcher reads the library the error names, and the `l3backend` matcher needs an L3 internal name (`\__`, `\@@_`) in the error's context.
- `Tlmgr::install` no longer fails when none of the requested packages is installed. The
  installed-check, `tlmgr info --only-installed`, exits 1 with no output for an unknown
  package, and `Tlmgr::info` treated that as a command failure. `info` now reports a
  package as unknown only on positive evidence: exit status exactly 1 (`tlmgr`'s status is
  a bitmask, so 2 and 3 are failures), and the listed rows plus the requested names that
  stderr reports in a `package NAME not locally!` (or `not found neither locally nor
  remote!`) line account for every requested name. Names compare as whole strings, the
  program-name prefix does not matter, and other stderr lines, such as perl's locale
  warnings, are ignored. Anything else is an error. The mocked `tlmgr` in the tests now
  answers like the real one, which is why the install tests had not caught this.

## 0.1.0

The first tag is a `0.x` pre-release. The API is not frozen: the first
consumers may find problems, which are fixed here and tagged.

Contents: log parsing, `Exec` and `Observer`, distribution detection, `tlmgr`,
and the compile driver with its engines, cleanup and output placement.
