use crate::Line;

pub struct Ledger {
    pub lines: Vec<Line>,
}

impl Ledger {
    pub fn balance(&self) -> u32 {
        self.lines.iter().map(crate::total).sum()
    }
}
