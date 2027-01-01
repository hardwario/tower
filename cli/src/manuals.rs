//! The manuals name only what there is: every `tower` command line they print is parsed by the real
//! parser, so a command or an option that was renamed cannot stay in them, and every link between
//! the pages leads to a file and a heading.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use clap::error::ErrorKind;
use clap::{CommandFactory as _, Parser as _};

use crate::args::Cli;

/// Every page that tells how to use `tower`.
fn pages() -> Vec<PathBuf> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let mut pages: Vec<PathBuf> = ["README.md", "AGENTS.md", "SECURITY.md"]
        .map(|p| root.join(p))
        .into();
    for dir in [
        "cli",
        "firmware",
        "hil",
        "gui",
        "crates/flasher",
        "crates/mqtt",
        "crates/hub",
    ] {
        pages.extend(["README.md", "AGENTS.md"].map(|p| root.join(dir).join(p)));
    }
    let mut dirs = vec![root.join("docs")];
    while let Some(dir) = dirs.pop() {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                dirs.push(path);
            } else if path.extension().is_some_and(|e| e == "md") {
                pages.push(path);
            }
        }
    }
    pages.retain(|p| p.exists());
    pages.sort();
    pages
}

/// The `tower` command lines of a page, each with its line number and whether it stands in a block
/// of code, where it is meant to be run as it is, or in a sentence, which may name just a part.
fn commands(page: &str) -> Vec<(usize, bool, String)> {
    let mut found = Vec::new();
    let mut code = false;
    for (n, line) in page.lines().enumerate() {
        if line.trim_start().starts_with("```") {
            code = !code;
        } else if code {
            let line = line.trim().trim_start_matches("$ ");
            if line == "tower" || line.starts_with("tower ") {
                found.push((n + 1, true, line.to_string()));
            }
        } else {
            // Every second piece between the backticks is code.
            for piece in line.split('`').skip(1).step_by(2) {
                if piece.starts_with("tower ") {
                    found.push((n + 1, false, piece.to_string()));
                }
            }
        }
    }
    found
}

/// A command line as the manuals write it, in words: quotes hold a word together, `<node>` and `MS`
/// stand for something (a time is written out, `30s`: a bare number is none), and a comment, a pipe or another command ends it. What is in brackets comes
/// apart from the rest, each of its alternatives (`[--json | --csv]`) on its own.
fn words(line: &str) -> (Vec<String>, Vec<Vec<String>>) {
    let (mut whole, mut options) = (Vec::new(), Vec::new());
    let mut optional: Option<Vec<String>> = None;
    let mut rest = line;
    loop {
        rest = rest.trim_start();
        let Some(first) = rest.chars().next() else { break };
        let (word, after) = match first {
            '#' | '&' | ';' | '>' | '\\' => break,
            '|' if optional.is_none() => break,
            '|' => {
                options.extend(optional.replace(Vec::new()));
                rest = &rest[1..];
                continue;
            }
            '[' => {
                optional = Some(Vec::new());
                rest = &rest[1..];
                continue;
            }
            ']' => {
                options.extend(optional.take());
                rest = &rest[1..];
                continue;
            }
            '"' | '\'' => {
                let end = rest[1..].find(first).map_or(rest.len(), |i| i + 1);
                (rest[1..end].to_string(), rest.get(end + 1..).unwrap_or(""))
            }
            // Any command: nothing after it to check.
            '<' if rest.starts_with("<command>") => break,
            // `<a file>` is one word, too.
            '<' => {
                let end = rest.find('>').map_or(rest.len(), |i| i + 1);
                (rest[..end].to_string(), &rest[end..])
            }
            _ => {
                let ends = |c: char| c.is_whitespace() || c == ']' && optional.is_some();
                let end = rest.find(ends).unwrap_or(rest.len());
                (rest[..end].to_string(), &rest[end..])
            }
        };
        rest = after;
        // A number is both a text and a number.
        let stands_for = word.starts_with('<')
            || word.len() > 1 && word.chars().all(|c| c.is_ascii_uppercase())
            || word == "N";
        let word = if stands_for { "1".into() } else { word };
        optional.as_mut().unwrap_or(&mut whole).push(word);
    }
    (whole, options)
}

/// Why `tower` does not take these words; `None` when it does.
fn refused(words: &[String], in_code: bool) -> Option<String> {
    let error = Cli::try_parse_from(words).err()?;
    match error.kind() {
        ErrorKind::DisplayHelp | ErrorKind::DisplayVersion => None,
        // A sentence names a command without what it takes.
        ErrorKind::MissingRequiredArgument
        | ErrorKind::MissingSubcommand
        | ErrorKind::DisplayHelpOnMissingArgumentOrSubcommand
            if !in_code =>
        {
            None
        }
        // Nor an option with it (`tower nodes add --window`).
        ErrorKind::InvalidValue if !in_code && error.to_string().contains("none was supplied") => None,
        _ => Some(error.to_string().lines().next().unwrap_or_default().to_string()),
    }
}

#[test]
fn every_command_in_the_manuals_exists() {
    Cli::command().debug_assert();
    let mut wrong = Vec::new();
    let mut checked = 0;
    // A bench record says what was run on its day, and keeps saying it.
    let record = |p: &PathBuf| p.components().any(|c| c.as_os_str() == "results");
    for path in pages().into_iter().filter(|p| !record(p)) {
        let page = std::fs::read_to_string(&path).unwrap();
        for (line, in_code, command) in commands(&page) {
            let (whole, options) = words(&command);
            let variants = std::iter::once(Vec::new()).chain(options);
            for option in variants {
                checked += 1;
                let words: Vec<String> = whole.iter().chain(&option).cloned().collect();
                if let Some(why) = refused(&words, in_code) {
                    wrong.push(format!("{}:{line}: `{command}`: {why}", path.display()));
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    assert!(
        checked > 100,
        "only {checked} commands found: are the pages read?"
    );
}

/// The lines of a page outside its blocks of code, with their numbers.
fn prose(page: &str) -> impl Iterator<Item = (usize, &str)> {
    let mut code = false;
    page.lines().enumerate().filter_map(move |(n, line)| {
        let fence = line.trim_start().starts_with("```");
        code ^= fence;
        (!code && !fence).then_some((n + 1, line))
    })
}

/// The names a link can give the headings of a page, made as GitHub makes them: lower case, only
/// letters, digits, `-` and `_`, a blank is a `-`, and a number after one that repeats.
fn headings(page: &str) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    for (_, line) in prose(page) {
        let title = line.trim_start_matches('#');
        if title.len() == line.len() || !title.starts_with(' ') {
            continue;
        }
        let name: String = title
            .trim()
            .to_lowercase()
            .chars()
            .filter(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | ' '))
            .map(|c| if c == ' ' { '-' } else { c })
            .collect();
        let free = (1..).map(|i| format!("{name}-{i}"));
        let mut free = std::iter::once(name.clone()).chain(free);
        names.insert(free.find(|n| !names.contains(n)).expect("without end"));
    }
    names
}

/// Where the links of a line lead, without the ones out of the repository.
fn links(line: &str) -> impl Iterator<Item = &str> {
    line.split("](").skip(1).filter_map(|rest| {
        let target = rest.split([')', ' ']).next()?;
        (!target.contains("://") && !target.starts_with("mailto:")).then_some(target)
    })
}

#[test]
fn every_link_in_the_manuals_leads_somewhere() {
    let mut wrong = Vec::new();
    let mut checked = 0;
    for path in pages() {
        let page = std::fs::read_to_string(&path).unwrap();
        for (n, line) in prose(&page) {
            for link in links(line) {
                checked += 1;
                let (file, heading) = link.split_once('#').unwrap_or((link, ""));
                let to = if file.is_empty() {
                    path.clone()
                } else {
                    path.parent().unwrap().join(file)
                };
                let found = if heading.is_empty() {
                    to.exists()
                } else {
                    std::fs::read_to_string(&to).is_ok_and(|p| headings(&p).contains(heading))
                };
                if !found {
                    wrong.push(format!("{}:{n}: {link}", path.display()));
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    assert!(checked > 100, "only {checked} links found: are the pages read?");
}

#[test]
fn headings_are_named_as_github_names_them() {
    let page = "# The `tower` CLI (v1)\n\n## Notes\n```sh\n# not one\n```\n## Notes\n#hashtag\n";
    let names: Vec<String> = headings(page).into_iter().collect();
    assert_eq!(names, ["notes", "notes-1", "the-tower-cli-v1"]);
    let found: Vec<&str> = links("see [a](b.md#c), [d](https://e.f) and ![g](h.svg)").collect();
    assert_eq!(found, ["b.md#c", "h.svg"]);
}

#[test]
fn a_line_is_read_as_the_manuals_write_it() {
    let read = |line: &str| {
        let (whole, options) = words(line);
        let join = |w: Vec<String>| w.join("|");
        (join(whole), options.into_iter().map(join).collect::<Vec<_>>())
    };
    assert_eq!(
        read("tower nodes shell <node> \"led on\" [--timeout MS] [--json | --csv]  # a comment"),
        (
            "tower|nodes|shell|1|led on".into(),
            vec!["--timeout|1".into(), "--json".into(), "--csv".into()]
        )
    );
    assert_eq!(read("tower logs | tee log.txt").0, "tower|logs");
    assert_eq!(read("tower exec 'export' > a.txt").0, "tower|exec|export");
    let words = |line: &str| read(line).0.split('|').map(str::to_string).collect::<Vec<_>>();
    assert!(refused(&words("tower nodes values lamp"), true).is_none());
    assert!(refused(&words("tower nodes"), false).is_none());
    assert!(refused(&words("tower nodes"), true).is_some());
    for gone in ["tower tui", "tower logs --colour never"] {
        assert!(refused(&words(gone), false).is_some(), "{gone}");
    }
}
