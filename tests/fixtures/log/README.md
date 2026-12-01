# Log fixtures

`expl3-aborted.log` is copied from Quarto 1 (`tests/unit/latexmk/expl3-aborted.log`
at `v1.12.3`, quarto-dev/quarto#7417), MIT, Copyright (c) Posit Software, PBC.

The other fixtures are written for this crate from the shape of real TeX logs.

## Captured logs (2026-11-25)

`engine-missing-package.log`, `engine-clean.log`, `engine-rerun.log`, and
`bibtex-missing-style.blg` are whole logs from real runs of `pdflatex
-interaction=nonstopmode` and `bibtex` (TeX Live 2025, TinyTeX, macOS 27, BibTeX
0.99d), run in a disposable copy of the tree with a cleared environment. The
only edit is that the copy's root path is replaced by `/texlive`. The documents:

- `engine-missing-package.log`: `\usepackage{pgfplots}` with no `pgfplots`
  installed; the engine exits 1.
- `engine-clean.log`: an empty `article`, second pass (the first pass logs
  `No file doc.aux.`, which asks for a rerun); exits 0, and its `Output written`
  line carries the byte count.
- `engine-rerun.log`: an `article` with a `\label` and a `\ref`, first pass;
  exits 0 and warns `Label(s) may have changed`.
- `bibtex-missing-style.blg`: `\bibliographystyle{agsm}` with no `agsm.bst`
  installed; BibTeX exits 2.

## Captured logs, Phase 5 audit (2026-11-30)

The `real-*` files are whole logs from real runs in a disposable copy of
TinyTeX (TeX Live 2025, macOS 27, run with a cleared environment,
`-interaction=nonstopmode -halt-on-error`). The only edit is that the copy's
root path is replaced by `/texlive`. Each is the log of `doc.tex`, whose
body is below the preamble shown:

| Fixture | Engine | Document |
| --- | --- | --- |
| `real-font-no-size.log` | pdflatex | `\font\x=nosuchfontzz` (no `at` size) |
| `real-fontspec-xelatex.log` | xelatex | `\usepackage{fontspec}\setmainfont{NoSuchFontZZ}` |
| `real-fontspec-spaces-xelatex.log` | xelatex | the same with `No Such Font ZZ` |
| `real-input-braced.log` | pdflatex | `\input{nosuchfilezz}` |
| `real-input-primitive.log` | pdflatex | `\input nosuchfilezz` |
| `real-encoding-file.log` | pdflatex | `\usepackage[LGR,T1]{fontenc}` (cbfonts absent) |
| `real-fd-missing.log` | pdflatex | `\fontfamily{zzfam}\selectfont` (a warning, exit 0) |
| `real-pdftex-encoding-file.log` | pdflatex | `\pdfmapfile{=my.map}`, whose entry names `nosuchenczz.enc` |
| `real-babel-unknown-option.log` | pdflatex | `\usepackage[nosuchlangzz]{babel}` |
| `real-babel-ok.log` | pdflatex | `\usepackage[english]{babel}`, first pass |
| `real-epstopdf.log` | pdflatex | `\includegraphics{logo}` with only `logo.eps`, no shell escape |
| `real-tikz-library.log` | pdflatex | `\usepackage{tikz}\usetikzlibrary{nosuchlibzz}` |
| `real-undefined-cs.log` | pdflatex | an undefined control sequence in an `article` |
| `real-documentmetadata-ok.log` | pdflatex | `\DocumentMetadata{pdfstandard=a-2b, lang=en-US}` |
| `real-documentmetadata-no-latex-lab.log` | pdflatex | the same, with the `latex-lab` directory moved aside in the copy |
| `real-tagpdf-no-alt.log` | lualatex | `\DocumentMetadata{lang=en-US, pdfstandard=ua-2, tagging=on}` and an image with no alt text |
| `real-tagpdf-no-language.log` | lualatex | the same without `lang` |
| `real-makeindex-errors.ilg` | makeindex | a `doc.idx` with an incomplete entry and an unmatched range |

| `real-pdfx-no-color-profile.log` | pdflatex | `\usepackage[a-1b]{pdfx}` with a `doc.xmpdata`, with the `colorprofiles` directory moved aside |
| `real-glossaries-no-language-module.log` | pdflatex | `\usepackage[english]{babel}\usepackage{glossaries}`, `glossaries-english` not installed |
| `real-datetime2-module-missing.log` | pdflatex | `\usepackage[english]{datetime2}`, `datetime2-english` not installed |
| `real-marginnote-first-pass.log` | pdflatex | `\marginnote{note}`, first pass (position unresolved) |
| `real-marginnote-resolved.log` | pdflatex | the same document, a later pass |
| `real-ctex-fandol-missing-xelatex.log` | xelatex | `\usepackage[fontset=fandol]{ctex}` with the `fandol` fonts moved aside |
| `real-ctex-fontset-unavailable-pdflatex.log` | pdflatex | `fontset=fandol` with the fonts present, which pdflatex cannot use |
| `real-ctex-fontset-not-found.log` | pdflatex | `fontset=nosuchzz` |

| `real-class-missing.log` | pdflatex | `\documentclass{nosuchclasszz}` |
| `real-font-pk-missing.log` | pdflatex | `\pdfmapfile{-pdftex.map}` and `\font\x=cmr10 scaled 1234`, with `mf` and `mf-nowin` moved aside and the generated PK removed |
| `real-missfont.log` | pdflatex | the `missfont.log` that the same run wrote |
| `real-mktexpk-stderr.txt` | pdflatex | the same run's stderr, which has `mktexpk: line 123: mf: command not found` |

`ctex`, `pdfx` (with `xmpincl`), `glossaries`, `datetime2` were added to the copy with `tlmgr install`
(`marginnote` and `sttools` were already there). `widetext` is not in TeX Live (a
search of the frozen 2025 repository for `/widetext.sty` finds nothing), so no
real log exists for the `Package widetext error` matcher.

The ctex 2.5 error is `! Critical Package ctex Error: CTeX fontset 'fandol' is
unavailable in current mode`, so the matcher that wants `! CTeX fontset` does not
read it. A missing `fandol` under xelatex fails in `fontspec` instead, which the
font matcher handles.

`real-tikz-library.log` and `real-undefined-cs.log` were the evidence for two
false positives that the upstream R matchers have. The tikz matcher now reads
only the library the `! Package tikz Error:` line names, not one that loaded
fine. The `l3backend` matcher now needs an L3 internal (`\__`, `\@@_`) in the
undefined-control-sequence context: every pdflatex log has the
`File: l3backend-pdftex.def` line the matcher reads, so a typo used to search
for an installed package.
