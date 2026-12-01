//! UTF-8 documents, UTF-16 protocol positions and 1-based model positions.
//!
//! LSP positions count UTF-16 code units by default (servers may negotiate
//! UTF-8 or UTF-32). The model and the code tools count Unicode characters.

use std::path::Path;

use lsp_types::Position;

use super::{LspError, Result};

pub(crate) const MAX_DOCUMENT: u64 = 8 * 1024 * 1024;

/// Only saved, bounded UTF-8 files inside this workspace may become LSP overlays.
pub(crate) async fn read(workspace: &Path, path: &Path) -> Result<String> {
    use tokio::io::AsyncReadExt;
    let checked = crate::tools::Workspace::new(&workspace.to_string_lossy())
        .and_then(|scope| scope.resolve(&path.to_string_lossy()))
        .map_err(LspError::Invalid)?;
    let file = tokio::fs::File::open(checked)
        .await
        .map_err(|error| LspError::Invalid(error.to_string()))?;
    let metadata = file
        .metadata()
        .await
        .map_err(|error| LspError::Invalid(error.to_string()))?;
    if !metadata.is_file() || metadata.len() > MAX_DOCUMENT {
        return Err(LspError::Invalid(
            "Expected a source file of at most 8 MiB".into(),
        ));
    }
    let mut bytes = Vec::new();
    file.take(MAX_DOCUMENT + 1)
        .read_to_end(&mut bytes)
        .await
        .map_err(|error| LspError::Invalid(error.to_string()))?;
    if bytes.len() as u64 > MAX_DOCUMENT {
        return Err(LspError::Invalid("Source file exceeds 8 MiB".into()));
    }
    String::from_utf8(bytes).map_err(|error| LspError::Invalid(error.to_string()))
}

fn width(c: char, encoding: &str) -> u32 {
    match encoding {
        "utf-8" => c.len_utf8() as u32,
        "utf-32" => 1,
        _ => c.len_utf16() as u32,
    }
}

/// Convert a position between encodings, rejecting lines or columns that split
/// a character or fall outside the document.
pub(crate) fn convert(text: &str, position: Position, from: &str, to: &str) -> Result<Position> {
    // `split` preserves the final empty line; CRLF counts as one terminator.
    let line = text
        .split('\n')
        .nth(position.line as usize)
        .ok_or_else(|| LspError::Invalid("Line is outside the saved document".into()))?;
    let line = line.strip_suffix('\r').unwrap_or(line);
    let (mut source, mut target) = (0, 0);
    for c in line.chars() {
        if source == position.character {
            return Ok(Position::new(position.line, target));
        }
        source += width(c, from);
        target += width(c, to);
    }
    if source == position.character {
        Ok(Position::new(position.line, target))
    } else {
        Err(LspError::Invalid(
            "Column is outside the saved line or splits a character".into(),
        ))
    }
}

pub(crate) fn end(text: &str, encoding: &str) -> Position {
    let line = text.bytes().filter(|byte| *byte == b'\n').count() as u32;
    let tail = text.rsplit('\n').next().unwrap_or("");
    let tail = tail.strip_suffix('\r').unwrap_or(tail);
    Position::new(line, tail.chars().map(|c| width(c, encoding)).sum())
}

/// Byte offset of a character index produced by converting to `utf-32`.
pub(crate) fn byte_at(text: &str, character: u32) -> Result<usize> {
    if character == 0 {
        return Ok(0);
    }
    let mut count = 0;
    for (byte, _) in text.char_indices() {
        if count == character {
            return Ok(byte);
        }
        count += 1;
    }
    if count == character {
        Ok(text.len())
    } else {
        Err(LspError::Invalid("Column is outside the saved line".into()))
    }
}

/// Model-facing 1-based line and Unicode column for a protocol position.
pub(crate) fn to_model(text: &str, position: Position, encoding: &str) -> Result<(u32, u32)> {
    let position = convert(text, position, encoding, "utf-32")?;
    Ok((position.line + 1, position.character + 1))
}

/// Protocol position for a model-facing 1-based line and Unicode column.
pub(crate) fn from_model(text: &str, line: u32, column: u32, encoding: &str) -> Result<Position> {
    if line == 0 || column == 0 {
        return Err(LspError::Invalid(
            "Line and column are 1-based and must be at least 1".into(),
        ));
    }
    convert(
        text,
        Position::new(line - 1, column - 1),
        "utf-32",
        encoding,
    )
}

/// Read a workspace file for position conversion; external paths stay raw.
pub(crate) fn read_blocking(path: &Path) -> Option<String> {
    std::fs::read_to_string(path).ok()
}

pub(crate) fn display(workspace: &Path, path: &Path) -> String {
    crate::paths::strip_workspace(workspace, path)
        .unwrap_or_else(|| path.to_path_buf())
        .display()
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unicode_crlf_and_character_boundaries() {
        let text = "a😀中\r\nb\n";
        assert_eq!(
            convert(text, Position::new(0, 3), "utf-16", "utf-8")
                .unwrap()
                .character,
            5
        );
        assert_eq!(
            convert(text, Position::new(0, 5), "utf-8", "utf-16")
                .unwrap()
                .character,
            3
        );
        assert_eq!(
            convert(text, Position::new(0, 2), "utf-32", "utf-16")
                .unwrap()
                .character,
            3
        );
        assert!(convert(text, Position::new(0, 2), "utf-16", "utf-8").is_err());
        assert!(convert(text, Position::new(0, 5), "utf-16", "utf-16").is_err());
        assert_eq!(end(text, "utf-8"), Position::new(2, 0));
        assert_eq!(end("a😀中\r\n", "utf-16"), Position::new(1, 0));
        assert_eq!(end("a😀中", "utf-8"), Position::new(0, 8));
    }

    #[test]
    fn model_positions_are_one_based_characters() {
        let text = "fn 名字() {}\n";
        assert_eq!(
            from_model(text, 1, 4, "utf-16").unwrap(),
            Position::new(0, 3)
        );
        assert_eq!(
            to_model(text, Position::new(0, 3), "utf-16").unwrap(),
            (1, 4)
        );
        assert_eq!(byte_at(text, 6).unwrap(), "fn 名字(".len());
        assert_eq!(
            byte_at(text, 99).unwrap_err(),
            LspError::Invalid("Column is outside the saved line".into())
        );
        assert!(from_model(text, 0, 1, "utf-16").is_err());
    }
}
