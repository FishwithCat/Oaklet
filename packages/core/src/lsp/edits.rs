//! Applying server-produced `WorkspaceEdit`s through the normal write path.

use std::collections::BTreeMap;
use std::path::PathBuf;

use lsp_types::{
    DocumentChangeOperation, DocumentChanges, OneOf, Position, TextEdit, WorkspaceEdit,
};

use super::{LspError, Result, documents};
use crate::tools::{FileDiff, Workspace, compute_diffs};

#[derive(Debug, Default)]
pub(crate) struct Applied {
    pub diffs: Vec<FileDiff>,
    pub paths: Vec<PathBuf>,
    pub edits: usize,
}

/// Apply every text edit in one `WorkspaceEdit`. All ranges are validated
/// before any file is written, so a bad edit cannot leave a half-applied tree.
pub(crate) fn apply(workspace: &Workspace, edit: WorkspaceEdit, encoding: &str) -> Result<Applied> {
    let mut per_file: BTreeMap<PathBuf, Vec<TextEdit>> = BTreeMap::new();
    if let Some(changes) = edit.changes {
        for (uri, edits) in changes {
            push(workspace, &mut per_file, &uri, edits)?;
        }
    }
    if let Some(changes) = edit.document_changes {
        match changes {
            DocumentChanges::Edits(edits) => {
                for edit in edits {
                    push(
                        workspace,
                        &mut per_file,
                        &edit.text_document.uri,
                        flatten(edit.edits),
                    )?;
                }
            }
            DocumentChanges::Operations(operations) => {
                for operation in operations {
                    match operation {
                        DocumentChangeOperation::Edit(edit) => {
                            push(
                                workspace,
                                &mut per_file,
                                &edit.text_document.uri,
                                flatten(edit.edits),
                            )?;
                        }
                        DocumentChangeOperation::Op(_) => {
                            return Err(LspError::Unsupported(
                                "The language server tried to create, rename or delete files; Oaklet does not apply those edits."
                                    .into(),
                            ));
                        }
                    }
                }
            }
        }
    }

    let mut staged = Vec::new();
    let mut edits = 0;
    for (path, changes) in per_file {
        let before = std::fs::read_to_string(&path).map_err(|error| {
            LspError::Invalid(format!("Cannot read {}: {error}", path.display()))
        })?;
        let mut ranges = Vec::with_capacity(changes.len());
        for change in changes {
            let start = offset(&before, change.range.start, encoding)?;
            let end = offset(&before, change.range.end, encoding)?;
            if end < start {
                return Err(LspError::Invalid(format!(
                    "The server returned a reversed edit for {}.",
                    path.display()
                )));
            }
            ranges.push((start, end, change.new_text));
        }
        ranges.sort_by_key(|(start, _, _)| *start);
        for pair in ranges.windows(2) {
            if pair[0].1 > pair[1].0 {
                return Err(LspError::Invalid(format!(
                    "The server returned overlapping edits for {}.",
                    path.display()
                )));
            }
        }
        let mut after = before.clone();
        for (start, end, text) in ranges.iter().rev() {
            after.replace_range(*start..*end, text);
        }
        edits += ranges.len();
        staged.push((path, before, after));
    }

    let mut applied = Applied::default();
    for (path, before, after) in staged {
        crate::tools::write_atomic(&path, &after, false).map_err(|error| {
            LspError::Invalid(format!("Cannot write {}: {error}", path.display()))
        })?;
        let display = documents::display(workspace.root(), &path);
        applied
            .diffs
            .extend(compute_diffs(&display, Some(&before), &after));
        applied.paths.push(path);
    }
    applied.edits = edits;
    Ok(applied)
}

fn flatten(edits: Vec<OneOf<TextEdit, lsp_types::AnnotatedTextEdit>>) -> Vec<TextEdit> {
    edits
        .into_iter()
        .map(|edit| match edit {
            OneOf::Left(edit) => edit,
            OneOf::Right(edit) => edit.text_edit,
        })
        .collect()
}

fn push(
    workspace: &Workspace,
    per_file: &mut BTreeMap<PathBuf, Vec<TextEdit>>,
    uri: &lsp_types::Url,
    edits: Vec<TextEdit>,
) -> Result<()> {
    let path = uri
        .to_file_path()
        .map_err(|_| LspError::Unsupported("The server edited a non-file document.".into()))?;
    let path = workspace
        .resolve(&path.to_string_lossy())
        .map_err(LspError::Invalid)?;
    workspace
        .ensure_writable(&path)
        .map_err(LspError::Invalid)?;
    per_file.entry(path).or_default().extend(edits);
    Ok(())
}

fn offset(text: &str, position: Position, encoding: &str) -> Result<usize> {
    let position = documents::convert(text, position, encoding, "utf-32")?;
    let line = text
        .split('\n')
        .nth(position.line as usize)
        .ok_or_else(|| LspError::Invalid("Line is outside the saved document.".into()))?;
    let line = line.strip_suffix('\r').unwrap_or(line);
    let start: usize = text
        .split('\n')
        .take(position.line as usize)
        .map(|line| line.len() + 1)
        .sum();
    Ok(start + documents::byte_at(line, position.character)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::test_support::temp_root;

    fn edit(_uri: lsp_types::Url, start: (u32, u32), end: (u32, u32), text: &str) -> TextEdit {
        TextEdit {
            range: lsp_types::Range::new(
                Position::new(start.0, start.1),
                Position::new(end.0, end.1),
            ),
            new_text: text.into(),
        }
    }

    fn workspace(tag: &str) -> (Workspace, PathBuf) {
        let root = temp_root(tag);
        std::fs::write(root.join("lib.rs"), "fn old() {}\nfn caller() { old(); }\n").unwrap();
        (Workspace::new(root.to_str().unwrap()).unwrap(), root)
    }

    #[test]
    fn applies_edits_from_changes_and_reports_diffs() {
        let (workspace, root) = workspace("lsp-edits");
        let uri = lsp_types::Url::from_file_path(root.join("lib.rs")).unwrap();
        let edit = WorkspaceEdit {
            changes: Some(
                [(
                    uri,
                    vec![
                        edit(
                            lsp_types::Url::from_file_path(root.join("lib.rs")).unwrap(),
                            (0, 3),
                            (0, 6),
                            "new",
                        ),
                        edit(
                            lsp_types::Url::from_file_path(root.join("lib.rs")).unwrap(),
                            (1, 14),
                            (1, 17),
                            "new",
                        ),
                    ],
                )]
                .into_iter()
                .collect(),
            ),
            document_changes: None,
            change_annotations: None,
        };
        let applied = apply(&workspace, edit, "utf-16").unwrap();
        assert_eq!(applied.edits, 2);
        assert_eq!(
            std::fs::read_to_string(root.join("lib.rs")).unwrap(),
            "fn new() {}\nfn caller() { new(); }\n"
        );
        assert!(!applied.diffs.is_empty());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn overlapping_edits_are_rejected_before_writing() {
        let (workspace, root) = workspace("lsp-edits-overlap");
        let uri = lsp_types::Url::from_file_path(root.join("lib.rs")).unwrap();
        let edit = WorkspaceEdit {
            changes: Some(
                [(
                    uri,
                    vec![
                        edit(
                            lsp_types::Url::from_file_path(root.join("lib.rs")).unwrap(),
                            (0, 3),
                            (0, 8),
                            "a",
                        ),
                        edit(
                            lsp_types::Url::from_file_path(root.join("lib.rs")).unwrap(),
                            (0, 6),
                            (0, 9),
                            "b",
                        ),
                    ],
                )]
                .into_iter()
                .collect(),
            ),
            document_changes: None,
            change_annotations: None,
        };
        assert!(matches!(
            apply(&workspace, edit, "utf-16"),
            Err(LspError::Invalid(message)) if message.contains("overlapping")
        ));
        assert_eq!(
            std::fs::read_to_string(root.join("lib.rs")).unwrap(),
            "fn old() {}\nfn caller() { old(); }\n"
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn edits_outside_the_workspace_are_rejected() {
        let (workspace, root) = workspace("lsp-edits-outside");
        let outside = temp_root("lsp-edits-outside-file");
        let path = outside.join("lib.rs");
        std::fs::write(&path, "fn old() {}\n").unwrap();
        let uri = lsp_types::Url::from_file_path(&path).unwrap();
        let edit = WorkspaceEdit {
            changes: Some(
                [(
                    uri,
                    vec![edit(
                        lsp_types::Url::from_file_path(&path).unwrap(),
                        (0, 3),
                        (0, 6),
                        "new",
                    )],
                )]
                .into_iter()
                .collect(),
            ),
            document_changes: None,
            change_annotations: None,
        };
        assert!(apply(&workspace, edit, "utf-16").is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "fn old() {}\n");
        std::fs::remove_dir_all(root).unwrap();
        std::fs::remove_dir_all(outside).unwrap();
    }

    #[test]
    fn utf16_columns_cover_astral_characters() {
        let (workspace, root) = workspace("lsp-edits-utf16");
        std::fs::write(root.join("lib.rs"), "// 😀 old\n").unwrap();
        let uri = lsp_types::Url::from_file_path(root.join("lib.rs")).unwrap();
        // "// " is 3 units, the emoji is 2 UTF-16 units, then a space.
        let edit = WorkspaceEdit {
            changes: Some(
                [(
                    uri,
                    vec![edit(
                        lsp_types::Url::from_file_path(root.join("lib.rs")).unwrap(),
                        (0, 6),
                        (0, 9),
                        "new",
                    )],
                )]
                .into_iter()
                .collect(),
            ),
            document_changes: None,
            change_annotations: None,
        };
        apply(&workspace, edit, "utf-16").unwrap();
        assert_eq!(
            std::fs::read_to_string(root.join("lib.rs")).unwrap(),
            "// 😀 new\n"
        );
        std::fs::remove_dir_all(root).unwrap();
    }
}
