pub struct Row {
    pub label: String,
    pub value: i64,
}

pub fn render_row(row: &Row) -> String {
    let label = row.label.trim();
    let sign = if row.value < 0 { "-" } else { "+" };
    let magnitude = row.value.abs();
    format!("{label}: {sign}{magnitude}")
}
