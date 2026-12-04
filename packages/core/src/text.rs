//! UTF-8 source text, line/column positions and byte offsets.
//!
//! Tools count 1-based lines and Unicode character columns. Conversion to a
//! byte offset happens here so every caller agrees about CRLF and wide
//! characters.

use std::path::Path;

pub(crate) const MAX_DOCUMENT: u64 = 8 * 1024 * 1024;

/// A 0-based line and encoding-width column.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Position {
    pub line: u32,
    pub character: u32,
}

impl Position {
    pub(crate) fn new(line: u32, character: u32) -> Self {
        Self { line, character }
    }
}

/// Only saved, bounded UTF-8 files inside this workspace may be read.
pub(crate) async fn read(workspace: &Path, path: &Path) -> Result<String, String> {
    use tokio::io::AsyncReadExt;
    let checked = crate::tools::Workspace::new(&workspace.to_string_lossy())
        .and_then(|scope| scope.resolve(&path.to_string_lossy()))?;
    let file = tokio::fs::File::open(checked)
        .await
        .map_err(|error| error.to_string())?;
    let metadata = file.metadata().await.map_err(|error| error.to_string())?;
    if !metadata.is_file() || metadata.len() > MAX_DOCUMENT {
        return Err("Expected a source file of at most 8 MiB".into());
    }
    let mut bytes = Vec::new();
    file.take(MAX_DOCUMENT + 1)
        .read_to_end(&mut bytes)
        .await
        .map_err(|error| error.to_string())?;
    if bytes.len() as u64 > MAX_DOCUMENT {
        return Err("Source file exceeds 8 MiB".into());
    }
    String::from_utf8(bytes).map_err(|error| error.to_string())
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
pub(crate) fn convert(
    text: &str,
    position: Position,
    from: &str,
    to: &str,
) -> Result<Position, String> {
    // `split` preserves the final empty line; CRLF counts as one terminator.
    let line = text
        .split('\n')
        .nth(position.line as usize)
        .ok_or_else(|| "Line is outside the saved document".to_owned())?;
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
        Err("Column is outside the saved line or splits a character".to_owned())
    }
}

pub(crate) fn end(text: &str, encoding: &str) -> Position {
    let line = text.bytes().filter(|byte| *byte == b'\n').count() as u32;
    let tail = text.rsplit('\n').next().unwrap_or("");
    let tail = tail.strip_suffix('\r').unwrap_or(tail);
    Position::new(line, tail.chars().map(|c| width(c, encoding)).sum())
}

/// Convert a line and column to an absolute UTF-8 byte offset.
pub(crate) fn offset(text: &str, position: Position, encoding: &str) -> Result<usize, String> {
    let position = convert(text, position, encoding, "utf-8")?;
    let start: usize = text
        .split_inclusive('\n')
        .take(position.line as usize)
        .map(str::len)
        .sum();
    Ok(start + position.character as usize)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_between_utf16_and_byte_offsets() {
        let text = "aé\nβc";
        let position = Position::new(0, 2);
        assert_eq!(
            convert(text, position, "utf-16", "utf-8").unwrap(),
            Position::new(0, 3)
        );
        assert_eq!(offset(text, Position::new(1, 1), "utf-32").unwrap(), 6);
        assert_eq!(end(text, "utf-32"), Position::new(1, 2));
    }
}
