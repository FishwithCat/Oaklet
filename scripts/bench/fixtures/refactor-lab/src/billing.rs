pub fn total_cents(unit_cents: u32, quantity: u32) -> u32 {
    unit_cents * quantity
}

pub fn invoice_total(lines: &[(u32, u32)]) -> u32 {
    lines
        .iter()
        .map(|(unit, quantity)| total_cents(*unit, *quantity))
        .sum()
}

pub fn discounted_total(lines: &[(u32, u32)], percent: u32) -> u32 {
    invoice_total(lines) * (100 - percent) / 100
}

pub fn parse_count(text: &str) -> Option<usize> {
    text.trim().parse().ok()
}

pub fn count_or_zero(text: &str) -> usize {
    parse_count(text).unwrap_or(0)
}
