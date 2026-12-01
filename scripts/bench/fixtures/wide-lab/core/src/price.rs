pub struct Line {
    pub unit_cents: u32,
    pub quantity: u32,
}

pub fn total(line: &Line) -> u32 {
    line.unit_cents * line.quantity
}
