use wide_core::{total, Line};

pub fn quote(line: &Line) -> u32 {
    total(line)
}

pub fn bulk(lines: &[Line]) -> u32 {
    lines.iter().map(total).sum()
}
