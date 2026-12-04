//! What a card without a binding on this device could be bound to. A card
//! shares a kind of target and keeps its name; the name is what the device
//! matches against.

use serde::{Deserialize, Serialize};

use super::{Target, sync::SharedTarget};

/// How sure a candidate is what a card stands for. `Exact` is the same name,
/// `Likely` is one name containing the other, and `Possible` is what the
/// search matched loosely. The order runs from least to most sure.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum Confidence {
    Possible,
    Likely,
    Exact,
}

/// Lowercase, without the marks names are written with: spaces, dots, dashes
/// and brackets. "Visual Studio Code" and "VisualStudioCode" are one name.
fn fold(value: &str) -> String {
    value
        .chars()
        .filter(|ch| {
            !ch.is_whitespace()
                && !matches!(
                    ch,
                    '.' | '-' | '_' | '+' | '(' | ')' | '[' | ']' | '（' | '）' | '【' | '】' | '·'
                )
        })
        .flat_map(char::to_lowercase)
        .collect()
}

/// A file's name without its last extension. A name that is only an extension
/// (".gitignore") or that ends in one (".env.") is kept as it is.
fn stem(value: &str) -> &str {
    match value.rsplit_once('.') {
        Some((head, tail)) if !head.is_empty() && !tail.is_empty() => head,
        _ => value,
    }
}

/// How well `candidate` is what a card is called. Names compare ignoring case
/// and separators, and a file matches its name with or without the extension:
/// a card called "report" is the file "report.docx".
pub fn confidence(title: &str, candidate: &str) -> Confidence {
    let title = fold(title);
    let name = fold(candidate);
    if title.is_empty() || name.is_empty() {
        return Confidence::Possible;
    }
    if title == name || title == fold(stem(candidate)) {
        return Confidence::Exact;
    }
    let (short, long) = if title.len() <= name.len() {
        (&title, &name)
    } else {
        (&name, &title)
    };
    // A single character is in too many names to say anything.
    if short.chars().count() >= 2 && long.contains(short.as_str()) {
        return Confidence::Likely;
    }
    Confidence::Possible
}

/// Whether a target of this device is the kind of thing the card shares: a
/// file for a file, a folder for a folder, and so on. The search for each
/// kind only looks where that kind is kept, and this is what a binding
/// finally goes by.
pub fn same_kind(shared: &SharedTarget, target: &Target) -> bool {
    match shared {
        SharedTarget::Application { .. } => matches!(
            target,
            Target::Application { .. } | Target::ShellApplication { .. }
        ),
        SharedTarget::File => matches!(target, Target::File { .. }),
        SharedTarget::Directory => matches!(target, Target::Directory { .. }),
        SharedTarget::Web { .. } => matches!(target, Target::Web { .. }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn level(title: &str, candidate: &str) -> &'static str {
        match confidence(title, candidate) {
            Confidence::Exact => "exact",
            Confidence::Likely => "likely",
            Confidence::Possible => "possible",
        }
    }

    #[test]
    fn the_same_name_is_exact_however_it_is_written() {
        for (title, candidate) in [
            ("微信", "微信"),
            ("VS Code", "vs code"),
            ("Visual Studio Code", "VisualStudioCode"),
            ("记事本 (旧)", "记事本（旧）"),
            ("report", "report.docx"),
            ("Report.DOCX", "report.docx"),
            ("a-b", "a_b"),
        ] {
            assert_eq!(level(title, candidate), "exact", "{title} / {candidate}");
        }
        // The whole name counts first: a longer name is not this one.
        assert_eq!(level("report", "report.final.docx"), "likely");
        assert_eq!(level("report", "reporting"), "likely");
    }

    #[test]
    fn one_name_inside_the_other_is_likely() {
        assert_eq!(level("Code", "Visual Studio Code"), "likely");
        assert_eq!(level("微信", "微信开发者工具"), "likely");
        assert_eq!(level("文件", "我的文件"), "likely");
        // A single character says nothing, and neither does a loose match.
        assert_eq!(level("码", "二维码"), "possible");
        assert_eq!(level("微信", "微 信"), "exact");
        assert_eq!(level("WeChat", "微信"), "possible");
        assert_eq!(level("", "anything"), "possible");
        assert_eq!(level("anything", ""), "possible");
    }

    #[test]
    fn a_file_matches_its_name_without_the_last_extension_only() {
        assert_eq!(stem("report.docx"), "report");
        assert_eq!(stem("archive.tar.gz"), "archive.tar");
        assert_eq!(stem(".gitignore"), ".gitignore");
        assert_eq!(stem("folder."), "folder.");
        assert_eq!(stem("no-extension"), "no-extension");
        assert_eq!(level("archive.tar", "archive.tar.gz"), "exact");
        // Punctuation is not part of a name, so the extension still counts as one.
        assert_eq!(level("notes", "notes.md"), "exact");
        assert_eq!(level("notes-md", "notes.md"), "exact");
    }

    #[test]
    fn a_candidate_has_to_be_the_kind_the_card_shares() {
        let file = Target::File {
            path: "C:\\a\\b.txt".into(),
        };
        let folder = Target::Directory {
            path: "C:\\a\\b".into(),
        };
        let application = Target::Application {
            path: "C:\\a\\b.lnk".into(),
        };
        let packaged = Target::ShellApplication {
            app_id: "P_p!App".into(),
        };
        let web = Target::Web {
            url: "https://b.test".into(),
        };
        for (shared, yes, no) in [
            (
                SharedTarget::Application { app_id: None },
                vec![&application, &packaged],
                vec![&file, &folder, &web],
            ),
            (
                SharedTarget::File,
                vec![&file],
                vec![&folder, &application, &web],
            ),
            (
                SharedTarget::Directory,
                vec![&folder],
                vec![&file, &application, &web],
            ),
            (
                SharedTarget::Web { url: None },
                vec![&web],
                vec![&file, &folder, &application],
            ),
        ] {
            for target in yes {
                assert!(same_kind(&shared, target), "{shared:?} {target:?}");
            }
            for target in no {
                assert!(!same_kind(&shared, target), "{shared:?} {target:?}");
            }
        }
    }

    #[test]
    fn confidence_is_ordered_from_least_to_most_sure() {
        assert!(Confidence::Exact > Confidence::Likely);
        assert!(Confidence::Likely > Confidence::Possible);
        assert_eq!(
            serde_json::to_string(&Confidence::Exact).unwrap(),
            "\"exact\""
        );
    }
}
